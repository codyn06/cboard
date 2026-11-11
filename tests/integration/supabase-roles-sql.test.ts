import { randomBytes } from "node:crypto";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  findGrantViolations,
  renderRolesSql,
  rolesSqlTemplate,
  splitParts,
} from "../../scripts/supabase/lib.js";
import { scramVerifier } from "../../scripts/supabase/scram.js";
import { dropDatabaseAfterClose } from "./harness.js";

function required(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function withUser(url: string, user: string, database?: string): string {
  const parsed = new URL(url);
  parsed.username = user;
  if (database) parsed.pathname = `/${database}`;
  return parsed.toString();
}

const creator = `cboard_sb_creator_${randomBytes(4).toString("hex")}`;
let server: pg.Pool;
let cboardExisted = false;

beforeAll(async () => {
  server = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
  const { rowCount } = await server.query("SELECT 1 FROM pg_database WHERE datname = 'cboard'");
  cboardExisted = rowCount !== 0;
  if (cboardExisted) return;
  // Stand-in for Supabase's `postgres`: not a superuser, CREATEROLE + CREATEDB, and administrator
  // of the two (here pre-existing) cboard roles, as it would be if it had created them.
  // The disposable cluster leaves cboard_migrator INHERIT; sql/01 insists on NOINHERIT (as
  // scripts/start.js creates it), so match that here and restore it afterwards.
  await server.query("ALTER ROLE cboard_migrator NOINHERIT");
  // cboard_readonly is cluster-global: created if missing (as sql/01a would) and never dropped,
  // so parallel test files and reruns share it harmlessly.
  await server.query(
    "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='cboard_readonly') THEN CREATE ROLE cboard_readonly LOGIN NOINHERIT; END IF; END $$",
  );
  await server.query(`CREATE ROLE ${creator} LOGIN CREATEROLE CREATEDB`);
  await server.query(
    `GRANT cboard_migrator, cboard_runtime, cboard_readonly TO ${creator} WITH ADMIN TRUE, SET FALSE, INHERIT FALSE`,
  );
});

afterAll(async () => {
  if (!cboardExisted) {
    await dropDatabaseAfterClose(server, "cboard");
    await server.query("DROP DATABASE IF EXISTS cboard");
    await server.query(`DROP OWNED BY ${creator}`);
    await server.query(`DROP ROLE IF EXISTS ${creator}`);
    await server.query("ALTER ROLE cboard_migrator INHERIT");
  }
  await server.end();
});

describe("sql/01 as a non-superuser creator (Supabase postgres)", () => {
  it("leaves cboard closed to PUBLIC and open to cboard_runtime", async () => {
    if (cboardExisted) return; // never touch a database named cboard that this test did not make
    const parts = splitParts(
      renderRolesSql(rolesSqlTemplate(), {
        migratorVerifier: scramVerifier("migrator-pw"),
        runtimeVerifier: scramVerifier("runtime-pw"),
        readonlyVerifier: scramVerifier("readonly-pw"),
      }),
    );
    const client = new pg.Client({
      connectionString: withUser(required("CBOARD_PG_ADMIN_URL"), creator, "postgres"),
    });
    await client.connect();
    try {
      for (const name of ["01a-roles", "01b-create-database", "01c-database-grants"]) {
        await client.query(parts[name] ?? "");
      }
      const { rows } = await client.query<{ datacl: string }>(
        "SELECT datacl::text FROM pg_database WHERE datname = 'cboard'",
      );
      const acl = rows[0]?.datacl ?? "";
      expect(acl).toContain("cboard_runtime=c/cboard_migrator");
      expect(acl).toContain("cboard_readonly=c/cboard_migrator");
      const role = await client.query<{ rolconnlimit: number; rolconfig: string[] }>(
        "SELECT rolconnlimit, rolconfig FROM pg_roles WHERE rolname = 'cboard_readonly'",
      );
      expect(role.rows[0]?.rolconnlimit).toBe(2);
      expect(role.rows[0]?.rolconfig).toEqual(
        expect.arrayContaining(["default_transaction_read_only=on", "statement_timeout=15s"]),
      );
      expect(acl.split(",").some((entry) => entry.replace(/[{}"]/g, "").startsWith("="))).toBe(
        false,
      );
      // 01c is repeatable once the temporary membership is gone only through migrate.js (documented).
    } finally {
      await client.end();
    }
  });

  it("the grant check fires on a database with the default ACL, and not once revoked", async () => {
    const name = `cboard_sb_${randomBytes(6).toString("hex")}`;
    await server.query(`CREATE DATABASE ${name}`);
    const url = withUser(
      required("CBOARD_PG_ADMIN_URL"),
      new URL(required("CBOARD_PG_ADMIN_URL")).username,
      name,
    );
    const db = new pg.Pool({ connectionString: url, max: 1 });
    try {
      const open = await findGrantViolations(db);
      expect(open).toContainEqual(
        expect.objectContaining({ kind: "database", grantee: "PUBLIC", severity: "FATAL" }),
      );
      await server.query(`GRANT CONNECT ON DATABASE ${name} TO anon`);
      await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
      const api = await findGrantViolations(db);
      expect(api).toEqual([
        expect.objectContaining({ kind: "database", grantee: "anon", privilege: "CONNECT" }),
      ]);
      await server.query(`REVOKE ALL ON DATABASE ${name} FROM anon`);
      expect(await findGrantViolations(db)).toEqual([]);
    } finally {
      await db.end();
      await dropDatabaseAfterClose(server, name);
    }
  });
});
