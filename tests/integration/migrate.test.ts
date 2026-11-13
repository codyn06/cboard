import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { newId, type Uuid } from "@cboard/contracts";
import { MIGRATIONS, MigrationError, migrate } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, creating, dropDatabaseAfterClose, mutating, setupUrls } from "./harness.js";

/** Phase 0 baseline of record, applied directly to build "existing" databases. */
const INIT_SQL = readFileSync(
  new URL("../../packages/postgres/migrations/001_init.sql", import.meta.url),
  "utf8",
);
const GUARD_TRIGGERS = [
  "evidence_relationships_review_guard",
  "findings_review_guard",
  "decisions_review_guard",
];

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

interface Fixture {
  name: string;
  /** Migration owner (NOCREATEDB), as in production. */
  owner: pg.Pool;
  /** Superuser connection to this database, for building and tampering with schemas. */
  admin: pg.Pool;
  runtime: pg.Pool;
  urls: { owner: string; runtime: string };
}

let server: pg.Pool;
const fixtures: Fixture[] = [];

beforeAll(() => {
  const adminUrl = process.env["CBOARD_PG_ADMIN_URL"];
  if (!adminUrl) throw new Error("CBOARD_PG_ADMIN_URL is required");
  server = new pg.Pool({ connectionString: adminUrl, max: 2 });
});

afterAll(async () => {
  for (const fx of fixtures) {
    await Promise.all([fx.owner.end(), fx.admin.end(), fx.runtime.end()]);
    await dropDatabaseAfterClose(server, fx.name);
  }
  await server.end();
});

/** A throwaway database owned by the migration role, like global-setup's. */
async function createDatabase(): Promise<Fixture> {
  const name = `cboard_mig_${randomBytes(6).toString("hex")}`;
  const urls = setupUrls();
  await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
  await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
  await server.query(`GRANT CONNECT ON DATABASE ${name} TO cboard_runtime`);
  const fx: Fixture = {
    name,
    owner: new pg.Pool({ connectionString: withDatabase(urls.owner, name), max: 6 }),
    admin: new pg.Pool({
      connectionString: withDatabase(process.env["CBOARD_PG_ADMIN_URL"] ?? "", name),
      max: 2,
    }),
    runtime: new pg.Pool({ connectionString: withDatabase(urls.runtime, name), max: 2 }),
    urls: { owner: withDatabase(urls.owner, name), runtime: withDatabase(urls.runtime, name) },
  };
  fixtures.push(fx);
  return fx;
}

/** A database that holds exactly the Phase 0 schema (001 only) and no migration history. */
async function existingPhase0(): Promise<Fixture> {
  const fx = await createDatabase();
  await fx.owner.query(INIT_SQL);
  return fx;
}

async function history(fx: Fixture): Promise<string[] | null> {
  const present = await fx.owner.query<{ t: string | null }>(
    `SELECT to_regclass('schema_migrations')::text AS t`,
  );
  if (present.rows[0]?.t === null) return null;
  const rows = await fx.owner.query<{ name: string }>(
    `SELECT name FROM schema_migrations ORDER BY name`,
  );
  return rows.rows.map((r) => r.name);
}

async function guardTriggers(fx: Fixture): Promise<string[]> {
  const rows = await fx.owner.query<{ tgname: string }>(
    `SELECT tgname FROM pg_trigger WHERE tgname = ANY ($1) ORDER BY tgname`,
    [GUARD_TRIGGERS],
  );
  return rows.rows.map((r) => r.tgname);
}

async function referenceDatabases(): Promise<string[]> {
  const rows = await server.query<{ datname: string }>(
    `SELECT datname FROM pg_database WHERE datname LIKE 'cboard\\_ref\\_%'`,
  );
  return rows.rows.map((r) => r.datname);
}

async function runtimeHas(fx: Fixture, table: string, privilege: string): Promise<boolean> {
  const result = await fx.owner.query<{ granted: boolean }>(
    `SELECT has_table_privilege('cboard_runtime', $1, $2) AS granted`,
    [table, privilege],
  );
  return result.rows[0]?.granted === true;
}

describe("migration runner", () => {
  it("fresh install applies 001 and 002 and records both", async () => {
    const fx = await createDatabase();
    expect(await migrate(fx.owner)).toEqual({ applied: [...MIGRATIONS], baselined: [] });
    expect(await history(fx)).toEqual([...MIGRATIONS]);
    expect(await guardTriggers(fx)).toEqual(GUARD_TRIGGERS.slice().sort());
  });

  it("013 locks the lifecycle functions and event table down to the runtime role", async () => {
    const fx = await createDatabase();
    await migrate(fx.owner);
    const fns = await fx.owner.query<{
      proname: string;
      definer: boolean;
      config: string[] | null;
    }>(
      `SELECT proname, prosecdef AS definer, proconfig AS config FROM pg_proc
        WHERE proname IN ('cboard_archive_project','cboard_restore_project','cboard_delete_project',
                          'cboard_lifecycle_project') ORDER BY proname`,
    );
    expect(fns.rows).toHaveLength(4);
    for (const fn of fns.rows) {
      expect(fn.definer).toBe(true);
      expect(fn.config).toContain("search_path=pg_catalog, public");
    }
    const execute = async (role: string, signature: string) =>
      (
        await fx.owner.query<{ ok: boolean }>(
          `SELECT has_function_privilege($1, $2, 'EXECUTE') AS ok`,
          [role, signature],
        )
      ).rows[0]?.ok;
    for (const signature of [
      "cboard_archive_project(uuid,uuid)",
      "cboard_restore_project(uuid,uuid)",
      "cboard_delete_project(uuid,uuid,text)",
    ]) {
      expect(await execute("cboard_runtime", signature)).toBe(true);
      expect(await execute("public", signature)).toBe(false);
    }
    expect(await execute("cboard_runtime", "cboard_lifecycle_project(uuid,uuid)")).toBe(false);
    expect(await runtimeHas(fx, "project_lifecycle_events", "SELECT")).toBe(true);
    for (const privilege of ["INSERT", "UPDATE", "DELETE", "TRUNCATE"]) {
      expect(await runtimeHas(fx, "project_lifecycle_events", privilege)).toBe(false);
    }
    expect(await runtimeHas(fx, "projects", "UPDATE")).toBe(false);
    expect(await runtimeHas(fx, "projects", "DELETE")).toBe(false);
    const open = await fx.owner.query(
      `SELECT 1 FROM information_schema.role_table_grants
        WHERE table_name='project_lifecycle_events' AND grantee='PUBLIC'`,
    );
    expect(open.rows).toEqual([]);
    // The event table is append-only even for its owner.
    await fx.owner.query(
      `INSERT INTO project_lifecycle_events(project_id, project_name, action, actor_id)
       VALUES (gen_random_uuid(), 'x', 'archive', gen_random_uuid())`,
    );
    await expect(fx.owner.query("DELETE FROM project_lifecycle_events")).rejects.toMatchObject({
      code: "23000",
    });
    await expect(
      fx.owner.query("UPDATE project_lifecycle_events SET project_name='y'"),
    ).rejects.toMatchObject({ code: "23000" });
  });

  it("a rerun is a no-op", async () => {
    const fx = await createDatabase();
    await migrate(fx.owner);
    expect(await migrate(fx.owner)).toEqual({ applied: [], baselined: [] });
    expect(await history(fx)).toEqual([...MIGRATIONS]);
  });

  it("an existing 001-only database baselines 001, applies only 002, keeps data, guard active", async () => {
    const fx = await existingPhase0();
    const world = await World.create(undefined, {}, fx.urls);
    const graph = await world.seedGraph(1);
    const relId = graph.relationshipIds[0] as Uuid;
    const reviewId = newId();
    await world.ok(
      world.envelope(
        "RecordReview",
        {
          review_id: reviewId,
          target: { kind: "EvidenceRelationship", id: relId, revision: 1 },
          judgment: "reviewed",
        },
        {
          targets: [creating(reviewId, "Review"), mutating(relId, "EvidenceRelationship", 1)],
        },
      ),
    );
    const rows = async (): Promise<number | undefined> =>
      (await fx.owner.query<{ n: number }>(`SELECT count(*)::int AS n FROM evidence_relationships`))
        .rows[0]?.n;
    expect(await rows()).toBe(2);
    expect(await history(fx)).toBeNull();
    expect(await guardTriggers(fx)).toEqual([]);

    const result = await migrate(fx.owner, { admin: server });
    expect(result).toEqual({ applied: MIGRATIONS.slice(1), baselined: [MIGRATIONS[0]] });
    expect(await history(fx)).toEqual([...MIGRATIONS]);
    expect(await rows()).toBe(2);
    expect(await referenceDatabases()).toEqual([]);

    // The guard is now enforced: a status change without a matching Review is refused.
    await expect(
      fx.runtime.query(
        `INSERT INTO evidence_relationships (workspace_id, id, revision, evidence_kind, evidence_id,
           claim_id, claim_revision, type, scope, explanation, extraction_method, review_status,
           assessment_state, review_ids, created_by, created_operation_id)
         SELECT workspace_id, id, 3, evidence_kind, evidence_id, claim_id, claim_revision, type,
                scope, explanation, extraction_method, 'rejected', assessment_state, review_ids,
                created_by, created_operation_id
           FROM evidence_relationships WHERE id = $1 AND revision = 2`,
        [relId],
      ),
    ).rejects.toMatchObject({ code: "23000" });
    await world.close();
    expect(await migrate(fx.owner, { admin: server })).toEqual({ applied: [], baselined: [] });
  });

  it("an owner without CREATEDB and no admin pool cannot verify, and writes no history", async () => {
    const fx = await existingPhase0();
    await expect(migrate(fx.owner)).rejects.toThrow(/may not CREATE DATABASE/);
    expect(await history(fx)).toBeNull();
    expect(await guardTriggers(fx)).toEqual([]);
  });

  it("a partial schema is rejected and history is left untouched", async () => {
    const fx = await createDatabase();
    await fx.owner.query(`CREATE TABLE commits (workspace_id uuid)`);
    const error = await migrate(fx.owner, { admin: server }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(MigrationError);
    expect((error as Error).message).toMatch(/missing relation operations/);
    expect(await history(fx)).toBeNull();
    expect(await referenceDatabases()).toEqual([]);
  });

  it("a migration that fails midway rolls back its changes and its history row", async () => {
    const fx = await existingPhase0();
    await fx.owner.query(
      `CREATE TABLE schema_migrations (name text PRIMARY KEY, applied_at timestamptz NOT NULL DEFAULT now())`,
    );
    await fx.owner.query(`INSERT INTO schema_migrations (name) VALUES ($1)`, [MIGRATIONS[0]]);
    // 002 creates review_status_guard() first, then fails on this trigger name collision.
    await fx.owner.query(
      `CREATE TRIGGER evidence_relationships_review_guard BEFORE DELETE ON evidence_relationships
         FOR EACH ROW EXECUTE FUNCTION deny_mutation()`,
    );
    await expect(migrate(fx.owner, { admin: server })).rejects.toThrow(/already exists/);
    expect(await history(fx)).toEqual([MIGRATIONS[0]]);
    const leftovers = await fx.owner.query<{ n: number }>(
      `SELECT (SELECT count(*) FROM pg_proc WHERE proname = 'review_status_guard')::int AS n`,
    );
    expect(leftovers.rows[0]?.n).toBe(0);
    expect(await guardTriggers(fx)).toEqual(["evidence_relationships_review_guard"]);
    // The connection used for the failed attempt is reusable and a clean retry state is intact.
    await expect(fx.owner.query("SELECT 1")).resolves.toBeDefined();
  });

  it("history that is unknown or out of order is rejected", async () => {
    for (const names of [["000_other.sql"], ["002_review_status_guard.sql"]]) {
      const fx = await createDatabase();
      await fx.owner.query(
        `CREATE TABLE schema_migrations (name text PRIMARY KEY, applied_at timestamptz NOT NULL DEFAULT now())`,
      );
      for (const name of names) {
        await fx.owner.query(`INSERT INTO schema_migrations (name) VALUES ($1)`, [name]);
      }
      await expect(migrate(fx.owner, { admin: server })).rejects.toThrow(/not a prefix/);
      expect(await history(fx)).toEqual(names);
      expect(await guardTriggers(fx)).toEqual([]);
    }
  });

  it("concurrent migrate() calls serialize: each file runs once", async () => {
    const fx = await createDatabase();
    const results = await Promise.all(Array.from({ length: 4 }, () => migrate(fx.owner)));
    expect(results.flatMap((r) => r.applied).sort()).toEqual([...MIGRATIONS]);
    expect(results.flatMap((r) => r.baselined)).toEqual([]);
    expect(await history(fx)).toEqual([...MIGRATIONS]);
  });
});

describe("baseline validation fails closed on any drift from 001", () => {
  /** Drops the single constraint of a type on a table (names are server-generated). */
  const dropConstraint = (table: string, type: "c" | "f" | "u") => async (fx: Fixture) => {
    const found = await fx.admin.query<{ conname: string }>(
      `SELECT conname FROM pg_constraint WHERE conrelid = $1::regclass AND contype = $2`,
      [table, type],
    );
    const name = found.rows[0]?.conname;
    if (!name) throw new Error(`no ${type} constraint on ${table}`);
    await fx.admin.query(`ALTER TABLE ${table} DROP CONSTRAINT ${name}`);
  };
  const sql = (statement: string) => async (fx: Fixture) => {
    await fx.admin.query(statement);
  };

  const cases: [string, (fx: Fixture) => Promise<void>, RegExp][] = [
    [
      "column type changed",
      sql(`ALTER TABLE reviews ALTER COLUMN comment TYPE varchar(10)`),
      /different column reviews\.comment/,
    ],
    [
      "NOT NULL dropped",
      sql(`ALTER TABLE reviews ALTER COLUMN reviewer_id DROP NOT NULL`),
      /different column reviews\.reviewer_id/,
    ],
    [
      "column default changed",
      sql(`ALTER TABLE commits ALTER COLUMN created_at SET DEFAULT '2000-01-01'`),
      /different column commits\.created_at/,
    ],
    [
      "column added",
      sql(`ALTER TABLE commits ADD COLUMN extra int`),
      /unexpected column commits\.extra/,
    ],
    [
      "CHECK dropped",
      dropConstraint("workspace_members", "c"),
      /missing constraint workspace_members\./,
    ],
    ["FOREIGN KEY dropped", dropConstraint("outbox", "f"), /missing constraint outbox\./],
    ["UNIQUE dropped", dropConstraint("commits", "u"), /missing constraint commits\./],
    [
      "FOREIGN KEY made immediate",
      sql(
        `ALTER TABLE operations ALTER CONSTRAINT operations_workspace_id_commit_id_fkey NOT DEFERRABLE`,
      ),
      /different constraint operations\.operations_workspace_id_commit_id_fkey: .*DEFERRABLE INITIALLY DEFERRED.*found .*false, false/,
    ],
    [
      "trigger dropped",
      sql(`DROP TRIGGER commits_immutable ON commits`),
      /missing trigger commits\.commits_immutable/,
    ],
    [
      "trigger disabled",
      sql(`ALTER TABLE commits DISABLE TRIGGER commits_immutable`),
      /different trigger commits\.commits_immutable/,
    ],
    [
      "index dropped",
      sql(`DROP INDEX operations_idempotency`),
      /missing index operations_idempotency/,
    ],
    [
      "function body altered",
      sql(
        `CREATE OR REPLACE FUNCTION deny_mutation() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$`,
      ),
      /different function deny_mutation\(\)/,
    ],
    [
      "function security attribute altered",
      sql(`ALTER FUNCTION deny_mutation() SECURITY DEFINER`),
      /different function deny_mutation\(\)/,
    ],
    ["extra table", sql(`CREATE TABLE extra_table (id int)`), /unexpected relation extra_table/],
    [
      "extra function",
      sql(`CREATE FUNCTION extra_fn() RETURNS int LANGUAGE sql AS 'SELECT 1'`),
      /unexpected function extra_fn\(\)/,
    ],
  ];

  it.each(cases)("%s", async (_label, tamper, message) => {
    const fx = await existingPhase0();
    await tamper(fx);
    const error = await migrate(fx.owner, { admin: server }).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(MigrationError);
    expect((error as Error).message).toMatch(/refusing to baseline/);
    expect((error as Error).message).toMatch(message);
    expect(await history(fx)).toBeNull();
    expect(await guardTriggers(fx)).toEqual([]);
    expect(await referenceDatabases()).toEqual([]);
  });

  it.each(["DELETE", "TRUNCATE"])(
    "an unexpected runtime %s grant is rejected and nothing changes",
    async (privilege) => {
      const fx = await existingPhase0();
      await fx.admin.query(`GRANT ${privilege} ON commits TO cboard_runtime`);
      expect(await runtimeHas(fx, "commits", privilege)).toBe(true);

      const error = await migrate(fx.owner, { admin: server }).catch((e: unknown) => e);
      expect(error).toBeInstanceOf(MigrationError);
      expect((error as Error).message).toMatch(/different relation commits/);
      expect((error as Error).message).toMatch(
        new RegExp(`different runtime_privileges commits.*${privilege}`),
      );

      // Neither the grant nor the migration history was touched by the failed attempt.
      expect(await runtimeHas(fx, "commits", privilege)).toBe(true);
      expect(await history(fx)).toBeNull();
      expect(await guardTriggers(fx)).toEqual([]);
      expect(await referenceDatabases()).toEqual([]);
    },
  );

  it("a missing runtime role grant is rejected", async () => {
    const fx = await existingPhase0();
    await fx.admin.query(`REVOKE INSERT ON commits FROM cboard_runtime`);
    await expect(migrate(fx.owner, { admin: server })).rejects.toThrow(
      /different runtime_privileges commits/,
    );
    expect(await history(fx)).toBeNull();
  });
});
