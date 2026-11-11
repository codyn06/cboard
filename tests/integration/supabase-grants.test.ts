import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { migrate } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  API_ROLES as LIB_API_ROLES,
  DATABASE_GRANTS_SQL,
  GRANT_CHECK_SQL,
  READONLY_GRANTS_SQL,
  failures,
  findGrantViolations,
  formatViolations,
  lockdownSql,
  runSupabaseMigration,
} from "../../scripts/supabase/lib.js";
import { dropDatabaseAfterClose } from "./harness.js";

function required(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

// anon/authenticated/service_role are cluster-global and exist on Supabase; here they are
// NOLOGIN stand-ins that are created if missing and never dropped, so reruns are harmless.
const API_ROLES = ["anon", "authenticated", "service_role"] as const;

let server: pg.Pool;
const created: string[] = [];

async function scratch(): Promise<{ name: string; url: string; admin: pg.Pool }> {
  const name = `cboard_sb_${randomBytes(6).toString("hex")}`;
  await server.query(`CREATE DATABASE ${name}`);
  await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
  created.push(name);
  const url = withDatabase(required("CBOARD_PG_ADMIN_URL"), name);
  return { name, url, admin: new pg.Pool({ connectionString: url, max: 1 }) };
}

beforeAll(async () => {
  server = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
  for (const role of API_ROLES) {
    await server.query(
      `DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='${role}') THEN CREATE ROLE ${role} NOLOGIN; END IF; END $$`,
    );
  }
  // sql/01a's read-only role, likewise created if missing and never dropped.
  await server.query(
    "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='cboard_readonly') THEN CREATE ROLE cboard_readonly LOGIN NOINHERIT; END IF; END $$",
  );
});

afterAll(async () => {
  for (const name of created) await dropDatabaseAfterClose(server, name);
  await server.end();
});

describe("Supabase Data API grant check", () => {
  it("fails on seeded bad grants, names them, and passes after the lockdown", async () => {
    const db = await scratch();
    try {
      expect(await findGrantViolations(db.admin)).toEqual([]);
      await db.admin.query(`
        CREATE TABLE secret_notes (id int PRIMARY KEY);
        CREATE SEQUENCE secret_seq;
        CREATE FUNCTION leaky() RETURNS int LANGUAGE sql AS 'SELECT 1';
        CREATE FUNCTION granted_fn() RETURNS int LANGUAGE sql AS 'SELECT 2';
        CREATE EXTENSION pg_trgm;
        GRANT SELECT ON secret_notes TO anon;
        GRANT USAGE ON SEQUENCE secret_seq TO authenticated;
        GRANT EXECUTE ON FUNCTION granted_fn() TO service_role;
        GRANT SELECT (id) ON secret_notes TO service_role;
        GRANT USAGE ON SCHEMA public TO anon;
        ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO authenticated;
        CREATE TABLE open_to_all (id int);
        GRANT SELECT ON open_to_all TO PUBLIC;
        GRANT CREATE ON SCHEMA public TO PUBLIC;
        ALTER DEFAULT PRIVILEGES GRANT USAGE ON TYPES TO anon;
        ALTER DEFAULT PRIVILEGES GRANT USAGE ON SCHEMAS TO service_role;
      `);
      const bad = await findGrantViolations(db.admin);
      const text = formatViolations(bad);
      expect(text).toContain("secret_notes grants SELECT to anon");
      expect(text).toContain("secret_seq grants USAGE to authenticated");
      expect(text).toContain("granted_fn() grants EXECUTE to service_role");
      expect(text).toContain("secret_notes.id grants SELECT to service_role");
      expect(text).toContain("leaky() grants EXECUTE to PUBLIC");
      expect(text).toContain("public grants USAGE to anon");
      expect(text).toMatch(/default_acl: .*schema public.* grants SELECT to authenticated/);
      expect(text).toContain("open_to_all grants SELECT to PUBLIC");
      expect(text).toContain("public grants CREATE to PUBLIC");
      expect(text).toMatch(/default_acl: .*type=T \(global\) grants USAGE to anon/);
      expect(text).toMatch(/default_acl: .*type=n \(global\) grants USAGE to service_role/);
      expect(bad.every((row) => row.severity === "FATAL")).toBe(true);
      // Extension functions (pg_trgm) are exempt from the PUBLIC EXECUTE rule.
      expect(text).not.toContain("similarity");

      await db.admin.query(lockdownSql());
      expect(await findGrantViolations(db.admin)).toEqual([]);
      // Idempotent, and extension functions keep working for PUBLIC.
      await db.admin.query(lockdownSql());
      expect(await findGrantViolations(db.admin)).toEqual([]);
      const { rows } = await db.admin.query<{ ok: boolean }>(
        "SELECT has_function_privilege('authenticated', 'similarity(text,text)', 'EXECUTE') AS ok",
      );
      expect(rows[0]?.ok).toBe(true);
      // New objects created later get no grants for these roles either.
      await db.admin.query(
        "CREATE TABLE later (id int); CREATE FUNCTION later_fn() RETURNS int LANGUAGE sql AS 'SELECT 3'",
      );
      expect(await findGrantViolations(db.admin)).toEqual([]);
    } finally {
      await db.admin.end();
    }
  });

  it("keeps the lockdown SQL role list in step with API_ROLES", () => {
    expect([...LIB_API_ROLES]).toEqual([...API_ROLES]);
    const quoted = LIB_API_ROLES.map((role) => `'${role}'`);
    expect(lockdownSql()).toContain(`IN (${quoted.join(", ")})`);
    expect(GRANT_CHECK_SQL).toContain(`IN (${quoted.join(",")})`);
  });

  it("reports default ACLs of roles the caller cannot act for as warnings", async () => {
    const other = "cboard_sb_other_owner";
    await server.query(
      `DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='${other}') THEN CREATE ROLE ${other} NOLOGIN; END IF; END $$`,
    );
    const name = `cboard_sb_${randomBytes(6).toString("hex")}`;
    await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
    created.push(name);
    const admin = new pg.Pool({
      connectionString: withDatabase(required("CBOARD_PG_ADMIN_URL"), name),
      max: 1,
    });
    const ownerUrl = withDatabase(required("CBOARD_PG_OWNER_URL"), name);
    const owner = new pg.Pool({ connectionString: ownerUrl, max: 1 });
    try {
      // A fresh database has the default (NULL) ACL; the owner's idempotent database grants
      // (what migrate.js applies first) close it.
      expect((await findGrantViolations(owner)).map((r) => r.kind)).toEqual(["database"]);
      await owner.query(DATABASE_GRANTS_SQL);
      await owner.query(DATABASE_GRANTS_SQL);
      expect(await findGrantViolations(owner)).toEqual([]);
      await admin.query(
        `ALTER DEFAULT PRIVILEGES FOR ROLE ${other} IN SCHEMA public GRANT SELECT ON TABLES TO anon`,
      );
      const rows = await findGrantViolations(owner);
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({ kind: "default_acl", severity: "WARNING", grantee: "anon" });
      expect(failures(rows)).toEqual([]);
      expect(failures(rows, true)).toHaveLength(1);
      // The caller cannot clear it, and the lockdown must not fail trying.
      await owner.query(lockdownSql());
      expect(await findGrantViolations(owner)).toHaveLength(1);
      const run = (...args: string[]) =>
        spawnSync(process.execPath, ["scripts/supabase/check-grants.js", ...args], {
          env: { ...process.env, CBOARD_GRANT_CHECK_URL: ownerUrl },
          encoding: "utf8",
          windowsHide: true,
        });
      const relaxed = run();
      expect(relaxed.status).toBe(0);
      expect(relaxed.stdout).toContain("[WARNING]");
      expect(run("--strict").status).toBe(1);
      expect(run("--sql").stdout).toContain("severity");
    } finally {
      await owner.end();
      await admin.query(`DROP OWNED BY ${other}`);
      await admin.end();
      await dropDatabaseAfterClose(server, name);
      created.splice(created.indexOf(name), 1);
      await server.query(`DROP ROLE IF EXISTS ${other}`);
    }
  });

  it("check-grants.js exits non-zero naming the object, then zero after lockdown", async () => {
    const db = await scratch();
    try {
      await db.admin.query("CREATE TABLE exposed (id int); GRANT ALL ON exposed TO anon");
      const run = (...args: string[]) =>
        spawnSync(process.execPath, ["scripts/supabase/check-grants.js", ...args], {
          env: { ...process.env, CBOARD_GRANT_CHECK_URL: db.url },
          encoding: "utf8",
          windowsHide: true,
        });
      const failing = run();
      expect(failing.status).toBe(1);
      expect(failing.stderr).toContain("exposed grants");
      const printed = run("--sql");
      expect(printed.status).toBe(0);
      expect(printed.stdout).toContain("aclexplode");
      await db.admin.query(lockdownSql());
      const passing = run();
      expect(passing.status).toBe(0);
      expect(passing.stdout).toContain("passed");
    } finally {
      await db.admin.end();
    }
  });

  it("locks down a migrated cboard database as the migrator, leaving the runtime role working", async () => {
    const ownerBase = required("CBOARD_PG_OWNER_URL");
    const runtimeBase = required("CBOARD_PG_RUNTIME_URL");
    const name = `cboard_sb_${randomBytes(6).toString("hex")}`;
    await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
    created.push(name);
    await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
    await server.query(`GRANT CONNECT ON DATABASE ${name} TO cboard_runtime`);
    const owner = new pg.Pool({ connectionString: withDatabase(ownerBase, name), max: 1 });
    const runtime = new pg.Pool({ connectionString: withDatabase(runtimeBase, name), max: 1 });
    try {
      await migrate(owner);
      // Fresh migrations leave PUBLIC EXECUTE on cboard's own functions: the check must see it.
      const before = await findGrantViolations(owner);
      expect(before.some((v) => v.grantee === "PUBLIC" && v.kind === "function")).toBe(true);
      await owner.query(lockdownSql());
      expect(await findGrantViolations(owner)).toEqual([]);
      const { rows } = await runtime.query<{ n: string }>(
        "SELECT count(*)::text AS n FROM workspace_members",
      );
      expect(rows[0]?.n).toBe("0");
    } finally {
      await owner.end();
      await runtime.end();
    }
  });

  it("gives cboard_readonly SELECT on every table but access_tokens, and nothing else", async () => {
    const name = `cboard_sb_${randomBytes(6).toString("hex")}`;
    await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
    created.push(name);
    const owner = new pg.Pool({
      connectionString: withDatabase(required("CBOARD_PG_OWNER_URL"), name),
      max: 1,
    });
    try {
      // What migrate.js runs: database grants, migrations, lockdown, read-only grants, check.
      await runSupabaseMigration(owner, migrate);
      await owner.query(READONLY_GRANTS_SQL); // idempotent
      const { rows } = await owner.query<{
        table: string;
        can_select: boolean;
        can_write: boolean;
      }>(
        `SELECT c.relname AS table,
                has_table_privilege('cboard_readonly', c.oid, 'SELECT') AS can_select,
                has_table_privilege('cboard_readonly', c.oid, 'INSERT,UPDATE,DELETE,TRUNCATE') AS can_write
           FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r','p')`,
      );
      expect(rows.length).toBeGreaterThan(10);
      expect(rows.some((r) => r.can_write)).toBe(false);
      expect(rows.find((r) => r.table === "access_tokens")?.can_select).toBe(false);
      expect(rows.filter((r) => r.table !== "access_tokens").every((r) => r.can_select)).toBe(true);
      const db = await owner.query<{ ok: boolean }>(
        "SELECT has_database_privilege('cboard_readonly', current_database(), 'CONNECT') AS ok",
      );
      expect(db.rows[0]?.ok).toBe(true);
      expect(await findGrantViolations(owner)).toEqual([]);
    } finally {
      await owner.end();
    }
  });
});
