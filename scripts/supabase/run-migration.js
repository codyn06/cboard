/* global process, console */
// Shared by migrate.js (local) and migrate-ci.js (CI): connect as cboard_migrator, migrate,
// lock down, check grants; and the CLI wrapper that reports failures without URLs or stacks.
import pg from "pg";
import { runSupabaseMigration } from "./lib.js";

/** Runs the migration over one pooled connection to `url` and logs the result. */
export async function migrateWithUrl(url) {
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

/** Runs `main`; on failure prints one line (database URLs removed) and sets exit code 1. */
export async function runCli(name, main) {
  try {
    await main();
  } catch (error) {
    const message = error instanceof Error ? error.message : "unknown error";
    console.error(`${name} failed: ${message.replace(/postgres(ql)?:\/\/\S+/g, "<url>")}`);
    process.exitCode = 1;
  }
}
