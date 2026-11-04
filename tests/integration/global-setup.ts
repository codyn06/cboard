import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { migrate } from "@cboard/postgres";
import pg from "pg";
import { validateRole, type RoleConfiguration } from "./role-config.js";

function required(name: string): string {
  const value = process.env[name];
  if (value) return value;
  const error = new Error(
    `${name} is required; use pre-provisioned direct login credentials or npm run test:isolated`,
  );
  error.stack = error.message;
  throw error;
}

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

function sameServer(a: string, b: string): boolean {
  const left = new URL(a);
  const right = new URL(b);
  return left.hostname === right.hostname && (left.port || "5432") === (right.port || "5432");
}

/** Normal tests validate pre-provisioned direct logins; they never mutate roles. */
export default async function setup(): Promise<() => Promise<void>> {
  // Snapshot renderer tests (T8) load the built page; build it when missing or stale.
  execFileSync(process.execPath, ["scripts/snapshot-page.js", "--quiet"], { windowsHide: true });
  const adminUrl = required("CBOARD_PG_ADMIN_URL");
  const ownerBase = required("CBOARD_PG_OWNER_URL");
  const runtimeBase = required("CBOARD_PG_RUNTIME_URL");
  if (!sameServer(adminUrl, ownerBase) || !sameServer(adminUrl, runtimeBase)) {
    throw new Error("test admin, owner and runtime URLs must use the same PostgreSQL endpoint");
  }
  const admin = new pg.Pool({ connectionString: adminUrl, max: 1 });
  const database = `cboard_test_${randomBytes(8).toString("hex")}`;
  let created = false;
  const cleanup = async () => {
    try {
      if (created) await admin.query(`DROP DATABASE ${database} WITH (FORCE)`);
    } finally {
      await admin.end();
    }
  };
  try {
    for (const [role, url] of [
      ["cboard_migrator", ownerBase],
      ["cboard_runtime", runtimeBase],
    ] as const) {
      const result = await admin.query<RoleConfiguration>(
        `SELECT r.rolname, r.rolsuper, r.rolcreatedb, r.rolcreaterole, r.rolreplication,
                r.rolbypassrls, r.rolcanlogin, r.rolinherit,
                ARRAY(SELECT parent.rolname::text FROM pg_auth_members m
                      JOIN pg_roles parent ON parent.oid=m.roleid WHERE m.member=r.oid) AS memberships
           FROM pg_roles r WHERE r.rolname=$1`,
        [role],
      );
      validateRole(role, result.rows[0]);
      const login = new pg.Pool({ connectionString: url, max: 1 });
      try {
        const identity = await login.query<{ current: string; session: string }>(
          `SELECT current_user::text AS current, session_user::text AS session`,
        );
        if (identity.rows[0]?.current !== role || identity.rows[0].session !== role) {
          throw new Error(
            `${role} requires its own direct login, without SET ROLE or session override`,
          );
        }
      } finally {
        await login.end();
      }
    }
    await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
    created = true;
    await admin.query(`REVOKE ALL ON DATABASE ${database} FROM PUBLIC`);
    await admin.query(`GRANT CONNECT ON DATABASE ${database} TO cboard_runtime`);
    const ownerUrl = withDatabase(ownerBase, database);
    const owner = new pg.Pool({ connectionString: ownerUrl, max: 1 });
    try {
      await migrate(owner);
    } finally {
      await owner.end();
    }
    process.env["CBOARD_PG_OWNER_URL"] = ownerUrl;
    process.env["CBOARD_PG_RUNTIME_URL"] = withDatabase(runtimeBase, database);
    return cleanup;
  } catch (error) {
    await cleanup();
    throw error;
  }
}
