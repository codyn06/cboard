/* global process, console, URL */
// Runs the cboard migrations on Supabase through the Supavisor pooler as cboard_migrator
// (session mode, TLS verified against SUPABASE_CA_CERT), then applies the Data API lockdown to
// the cboard database and runs the grant check there.
//   needs: .local/supabase-roles.json, SUPABASE_PROJECT_REF, SUPABASE_POOLER_HOST,
//          SUPABASE_CA_CERT [, SUPABASE_POOLER_PORT], and `npm run build` (tsc -b) first.
//   --dry-run  builds and writes the URLs but does not connect.
// URLs with passwords go to .local/ files only; stdout/stderr show masked URLs.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import pg from "pg";
import { buildUrls, findGrantViolations, formatViolations, lockdownSql, maskUrl } from "./lib.js";
import { secretsPath } from "./generate-secrets.js";

const local = (name) => fileURLToPath(new URL(`../../.local/${name}`, import.meta.url));
const secrets = JSON.parse(readFileSync(secretsPath, "utf8"));
const urls = buildUrls(process.env, secrets);
const migratorFile = local("supabase-migrator-url.txt");
const runtimeFile = local("supabase-runtime-url.txt");
writeFileSync(migratorFile, `${urls.migrator}\n`, { mode: 0o600 });
writeFileSync(runtimeFile, `${urls.runtime}\n`, { mode: 0o600 });
console.log(
  `migrator URL (${maskUrl(urls.migrator)}) written to ${migratorFile}  [GitHub Actions secret]`,
);
console.log(`runtime URL  (${maskUrl(urls.runtime)}) written to ${runtimeFile}  [Render env]`);
if (process.argv.includes("--dry-run")) process.exit(0);

const { migrate } = await import("../../packages/postgres/dist/index.js").catch(() => {
  throw new Error("packages/postgres/dist is missing; run `npx tsc -b` first");
});
const pool = new pg.Pool({ connectionString: urls.migrator, max: 1 });
try {
  console.log(JSON.stringify(await migrate(pool)));
  await pool.query(lockdownSql());
  const violations = await findGrantViolations(pool);
  if (violations.length > 0) {
    throw new Error(`grant check failed in the cboard database:\n${formatViolations(violations)}`);
  }
  console.log("lockdown applied; grant check passed in the cboard database");
} catch (error) {
  console.error(`migration failed (${maskUrl(urls.migrator)}): ${error.message}`);
  process.exitCode = 1;
} finally {
  await pool.end();
}
