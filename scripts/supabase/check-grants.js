/* global process, console */
// Fails (exit 1) when schema public grants anything to anon/authenticated/service_role, when
// function EXECUTE is granted to PUBLIC, or when a default ACL would do either for new objects.
//   CBOARD_GRANT_CHECK_URL=postgres://... node scripts/supabase/check-grants.js
//   node scripts/supabase/check-grants.js --sql     (print the query, to run it through an MCP)
import pg from "pg";
import { GRANT_CHECK_SQL, findGrantViolations, formatViolations, maskUrl } from "./lib.js";

if (process.argv.includes("--sql")) {
  console.log(`${GRANT_CHECK_SQL.trim()};`);
} else {
  const url = process.env["CBOARD_GRANT_CHECK_URL"];
  if (!url) {
    console.error("CBOARD_GRANT_CHECK_URL is required (or pass --sql to print the query)");
    process.exit(2);
  }
  const client = new pg.Client({ connectionString: url });
  try {
    await client.connect();
    const rows = await findGrantViolations(client);
    if (rows.length > 0) {
      console.error(
        `grant check FAILED: ${rows.length} offending grant(s)\n${formatViolations(rows)}`,
      );
      process.exitCode = 1;
    } else {
      console.log(
        "grant check passed: no grants to anon/authenticated/service_role or PUBLIC functions",
      );
    }
  } catch (error) {
    console.error(`grant check could not run against ${maskUrl(url)}: ${error.message}`);
    process.exitCode = 2;
  } finally {
    await client.end().catch(() => undefined);
  }
}
