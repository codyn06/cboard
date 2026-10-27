import { randomBytes } from "node:crypto";
import { migrate } from "@cboard/postgres";
import pg from "pg";

const DATABASE = "cboard_test";
const MIGRATOR = "cboard_migrator";
const RUNTIME = "cboard_runtime";

function withDatabase(url: string, database: string, user?: string, password?: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  if (user) parsed.username = user;
  if (password) parsed.password = password;
  return parsed.toString();
}

/** Creates or resets a non-superuser login role with a fresh per-run password. */
async function loginRole(admin: pg.Pool, role: string, attributes: string): Promise<string> {
  const password = randomBytes(18).toString("base64url");
  const exists = await admin.query(`SELECT 1 FROM pg_roles WHERE rolname = $1`, [role]);
  const verb = exists.rowCount === 0 ? "CREATE" : "ALTER";
  await admin.query(`${verb} ROLE ${role} LOGIN ${attributes} PASSWORD '${password}'`);
  return password;
}

/**
 * Recreates a throwaway database owned by the migration role, applies migrations as that
 * role, and hands tests a separate least-privilege runtime login (Q1: no SET ROLE).
 */
export default async function setup(): Promise<void> {
  const adminUrl = process.env["CBOARD_PG_ADMIN_URL"];
  if (!adminUrl) {
    throw new Error("CBOARD_PG_ADMIN_URL is required (postgres://user@host:5432/postgres)");
  }
  const admin = new pg.Pool({ connectionString: adminUrl, max: 1 });
  const migratorPassword = await loginRole(
    admin,
    MIGRATOR,
    "NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS",
  );
  const runtimePassword = await loginRole(
    admin,
    RUNTIME,
    "NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS NOINHERIT",
  );
  await admin.query(`DROP DATABASE IF EXISTS ${DATABASE} WITH (FORCE)`);
  await admin.query(`CREATE DATABASE ${DATABASE} OWNER ${MIGRATOR}`);
  await admin.query(`REVOKE ALL ON DATABASE ${DATABASE} FROM PUBLIC`);
  await admin.query(`GRANT CONNECT ON DATABASE ${DATABASE} TO ${RUNTIME}`);
  await admin.end();

  const ownerUrl = withDatabase(adminUrl, DATABASE, MIGRATOR, migratorPassword);
  const owner = new pg.Pool({ connectionString: ownerUrl, max: 1 });
  await migrate(owner);
  await owner.end();

  process.env["CBOARD_PG_OWNER_URL"] = ownerUrl;
  process.env["CBOARD_PG_RUNTIME_URL"] = withDatabase(adminUrl, DATABASE, RUNTIME, runtimePassword);
}
