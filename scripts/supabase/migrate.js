/* global process, console */
// Runs the cboard migrations on Supabase through the Supavisor pooler as cboard_migrator
// (session mode, TLS verified against SUPABASE_CA_CERT), then applies the Data API lockdown to
// the cboard database and runs the grant check there (any finding, warnings included, fails).
//   needs: .local/supabase-roles.json, SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST,
//          SUPABASE_CA_CERT [, SUPABASE_POOLER_PORT], and `npm run build` (tsc -b) first.
//   --dry-run  validates the inputs and builds the URLs; writes no file and does not connect.
// URLs with passwords go to .local/ files only; stdout/stderr show masked URLs.
import pg from "pg";
import {
  DATABASE_GRANTS_SQL,
  buildUrls,
  findGrantViolations,
  formatViolations,
  loadSecrets,
  localPath,
  lockdownSql,
  maskUrl,
  writeSecretFile,
} from "./lib.js";

async function main() {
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
  console.log(`migrator URL written to ${migratorFile}  [GitHub Actions secret]`);
  console.log(`runtime URL written to ${runtimeFile}  [Render env]`);

  const { migrate } = await import("../../packages/postgres/dist/index.js").catch(() => {
    throw new Error("packages/postgres/dist is missing; run `npx tsc -b` first");
  });
  const pool = new pg.Pool({ connectionString: urls.migrator, max: 1 });
  pool.on("error", (error) => {
    console.error(`database connection error: ${error.message}`);
  });
  try {
    // Self-healing: database-level grants must be applied by the owner (this login), and a
    // creator with INHERIT FALSE cannot do it from sql/01c.
    await pool.query(DATABASE_GRANTS_SQL);
    console.log(JSON.stringify(await migrate(pool)));
    await pool.query(lockdownSql());
    const findings = await findGrantViolations(pool);
    if (findings.length > 0) {
      throw new Error(`grant check failed in the cboard database:\n${formatViolations(findings)}`);
    }
    console.log("lockdown applied; grant check passed in the cboard database");
  } finally {
    await pool.end().catch(() => undefined);
  }
}

try {
  await main();
} catch (error) {
  console.error(
    `supabase:migrate failed: ${error instanceof Error ? error.message : "unknown error"}`,
  );
  process.exitCode = 1;
}
