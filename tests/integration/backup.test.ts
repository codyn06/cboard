import { randomBytes } from "node:crypto";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { migrate } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import {
  collectManifest,
  compareManifest,
  dumpWithManifest,
  parseAgeRecipient,
  pgEnvFromUrl,
  restoreAndCollect,
} from "../../scripts/backup/lib.js";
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

let server: pg.Pool;
let dir: string;
const created: string[] = [];

beforeAll(() => {
  server = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
  dir = mkdtempSync(path.join(tmpdir(), "cboard-backup-"));
});

afterAll(async () => {
  for (const name of created) await dropDatabaseAfterClose(server, name);
  await server.end();
  rmSync(dir, { recursive: true, force: true });
});

describe("backup helpers", () => {
  it("maps a URL to PG* variables without changing the password", () => {
    const env = pgEnvFromUrl(
      "postgres://cboard_migrator.ref:p%40ss%2Fw@h.pooler.supabase.com:6543/cboard?sslmode=verify-full&sslrootcert=/tmp/ca.crt",
    );
    expect(env).toEqual({
      PGHOST: "h.pooler.supabase.com",
      PGPORT: "6543",
      PGUSER: "cboard_migrator.ref",
      PGPASSWORD: "p@ss/w",
      PGDATABASE: "cboard",
      PGSSLMODE: "verify-full",
      PGSSLROOTCERT: "/tmp/ca.crt",
    });
    expect(pgEnvFromUrl("postgres://u@127.0.0.1/db")).toEqual({
      PGHOST: "127.0.0.1",
      PGPORT: "5432",
      PGUSER: "u",
      PGDATABASE: "db",
    });
  });

  it("accepts only an age X25519 recipient", () => {
    const recipient = `age1${"q".repeat(58)}`;
    expect(parseAgeRecipient(` ${recipient}\n`)).toBe(recipient);
    expect(() => parseAgeRecipient("")).toThrow(/BACKUP_AGE_RECIPIENT/);
    expect(() => parseAgeRecipient("AGE-SECRET-KEY-1ABC")).toThrow(/public/);
    expect(() => parseAgeRecipient(`age1${"q".repeat(10)}`)).toThrow(/public/);
  });

  it("reports every difference between two manifests", () => {
    const base = { latestMigration: "009_x.sql", migrationCount: 9, tables: { a: 1, b: 2 } };
    expect(compareManifest(base, structuredClone(base))).toEqual([]);
    expect(
      compareManifest(base, {
        latestMigration: "008_y.sql",
        migrationCount: 8,
        tables: { a: 1, b: 3, c: 0 },
      }),
    ).toEqual([
      "latestMigration: expected 009_x.sql, got 008_y.sql",
      "migrationCount: expected 9, got 8",
      "table b: expected 2 rows, got 3",
      "table c: not in the backup",
    ]);
    expect(compareManifest(base, { ...base, tables: { a: 1 } })).toEqual([
      "table b: missing after restore",
    ]);
  });
});

describe("dump and restore", () => {
  it("restores a migrated database with the same rows, owners and grants", async () => {
    const source = `cboard_bk_${randomBytes(6).toString("hex")}`;
    const target = `cboard_bk_${randomBytes(6).toString("hex")}`;
    await server.query(`CREATE DATABASE ${source} OWNER cboard_migrator`);
    created.push(source, target);
    await server.query(`REVOKE ALL ON DATABASE ${source} FROM PUBLIC`);
    await server.query(`GRANT CONNECT ON DATABASE ${source} TO cboard_runtime`);
    const sourceUrl = withDatabase(required("CBOARD_PG_OWNER_URL"), source);
    const owner = new pg.Pool({ connectionString: sourceUrl, max: 1 });
    try {
      await migrate(owner);
      await owner.query(
        "INSERT INTO workspace_sequences (workspace_id, last_sequence) VALUES (gen_random_uuid(), 7)",
      );
    } finally {
      await owner.end();
    }

    const file = path.join(dir, "cboard.dump");
    const manifest = await dumpWithManifest({ url: sourceUrl, file });
    expect(existsSync(file)).toBe(true);
    expect(manifest.tables["workspace_sequences"]).toBe(1);
    expect(manifest.latestMigration).toMatch(/^\d{3}_.+\.sql$/);
    expect(manifest.serverVersion).toMatch(/^\d+/);

    const restored = await restoreAndCollect({
      adminUrl: required("CBOARD_PG_ADMIN_URL"),
      database: target,
      file,
    });
    expect(compareManifest(manifest, restored)).toEqual([]);

    const runtime = new pg.Pool({
      connectionString: withDatabase(required("CBOARD_PG_RUNTIME_URL"), target),
      max: 1,
    });
    try {
      const { rows } = await runtime.query<{ n: string }>(
        "SELECT count(*)::text AS n FROM workspace_sequences",
      );
      expect(rows[0]?.n).toBe("1");
    } finally {
      await runtime.end();
    }

    const admin = new pg.Pool({
      connectionString: withDatabase(required("CBOARD_PG_ADMIN_URL"), target),
      max: 1,
    });
    try {
      await admin.query(
        "INSERT INTO workspace_sequences (workspace_id, last_sequence) VALUES (gen_random_uuid(), 1)",
      );
      expect(compareManifest(manifest, await collectManifest(admin))).toEqual([
        "table workspace_sequences: expected 1 rows, got 2",
      ]);
    } finally {
      await admin.end();
    }
  });
});
