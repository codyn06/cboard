import { migrate } from "@cboard/postgres";
import pg from "pg";

const DATABASE = "cboard_test";
const RUNTIME_PASSWORD = "cboard_runtime_test";

function withDatabase(url: string, database: string, user?: string, password?: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  if (user) parsed.username = user;
  if (password) parsed.password = password;
  return parsed.toString();
}

/** Recreates a throwaway database and applies migrations as the migration owner. */
export default async function setup(): Promise<void> {
  const adminUrl = process.env["CBOARD_PG_ADMIN_URL"];
  if (!adminUrl) {
    throw new Error("CBOARD_PG_ADMIN_URL is required (postgres://user:pass@host:5432/postgres)");
  }
  const admin = new pg.Pool({ connectionString: adminUrl, max: 1 });
  await admin.query(`DROP DATABASE IF EXISTS ${DATABASE} WITH (FORCE)`);
  await admin.query(`CREATE DATABASE ${DATABASE}`);
  await admin.end();

  const ownerUrl = withDatabase(adminUrl, DATABASE);
  const owner = new pg.Pool({ connectionString: ownerUrl, max: 1 });
  await migrate(owner);
  await owner.query(`ALTER ROLE cboard_runtime LOGIN PASSWORD '${RUNTIME_PASSWORD}'`);
  await owner.end();

  process.env["CBOARD_PG_OWNER_URL"] = ownerUrl;
  process.env["CBOARD_PG_RUNTIME_URL"] = withDatabase(
    adminUrl,
    DATABASE,
    "cboard_runtime",
    RUNTIME_PASSWORD,
  );
}
