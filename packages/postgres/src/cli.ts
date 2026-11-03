import pg from "pg";
import { existsSync } from "node:fs";
import { loadEnvFile } from "node:process";
import { migrate } from "./migrate.js";
import { preflightMig003 } from "./mig003.js";

if (existsSync(".env")) loadEnvFile(".env");
const url = process.env["CBOARD_PG_OWNER_URL"];
if (!url) throw new Error("CBOARD_PG_OWNER_URL (migration owner connection string) is required");
const args = process.argv.slice(2);
const pool = new pg.Pool({ connectionString: url, max: 1 });
try {
  if (args[0] === "--check" && args[1] === "003") {
    const report = await preflightMig003(pool);
    console.log(JSON.stringify(report, null, 2));
    process.exitCode = report.issue_count > 0 ? 1 : 0;
  } else if (args.length === 0) {
    console.log(JSON.stringify(await migrate(pool)));
  } else {
    throw new Error("usage: npm run migrate [-- --check 003]");
  }
} finally {
  await pool.end();
}
