/* global process, console */
// Grant check for the Supabase Data API. Exit 1 on any FATAL finding in schema public: a grant to
// anon/authenticated/service_role (or to PUBLIC on relations), function EXECUTE for PUBLIC on a
// non-extension function, a schema privilege, or a default ACL the caller can clear. Default ACLs
// owned by a role the caller cannot act for (supabase_admin) are WARNINGs: listed, exit 0, unless
// --strict is given.
//   CBOARD_GRANT_CHECK_URL=postgres://... node scripts/supabase/check-grants.js [--strict]
//   node scripts/supabase/check-grants.js --sql     (print the query, to run it through an MCP)
import pg from "pg";
import {
  GRANT_CHECK_SQL,
  failures,
  findGrantViolations,
  formatViolations,
  maskUrl,
} from "./lib.js";

if (process.argv.includes("--sql")) {
  console.log(`${GRANT_CHECK_SQL.trim()};`);
} else {
  const url = process.env["CBOARD_GRANT_CHECK_URL"];
  if (!url) {
    console.error("CBOARD_GRANT_CHECK_URL is required (or pass --sql to print the query)");
    process.exit(2);
  }
  const strict = process.argv.includes("--strict");
  const client = new pg.Client({ connectionString: url });
  try {
    await client.connect();
    const rows = await findGrantViolations(client);
    const bad = failures(rows, strict);
    if (bad.length > 0) {
      console.error(
        `grant check FAILED: ${bad.length} offending grant(s)\n${formatViolations(rows)}`,
      );
      process.exitCode = 1;
    } else {
      console.log("grant check passed: no fatal findings in schema public");
      if (rows.length > 0) {
        console.log(`${rows.length} warning(s) (default ACLs of roles this login cannot act for):`);
        console.log(formatViolations(rows));
      }
    }
  } catch (error) {
    console.error(`grant check could not run against ${maskUrl(url)}: ${error.message}`);
    process.exitCode = 2;
  } finally {
    await client.end().catch(() => undefined);
  }
}
