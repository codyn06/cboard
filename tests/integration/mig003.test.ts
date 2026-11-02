import { createHash, randomBytes } from "node:crypto";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { newId, type Mig003Report, type Uuid } from "@cboard/contracts";
import { Db, migrate, preflightMig003 } from "@cboard/postgres";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, dropDatabaseAfterClose, setupUrls } from "./harness.js";

const AT_002 = "002_review_status_guard.sql" as const;
const VECTORS = JSON.parse(
  readFileSync(new URL("../fixtures/identity-vectors.json", import.meta.url), "utf8"),
) as { scheme: string; raw: string; expected: string | null }[];

function withDatabase(url: string, database: string): string {
  const parsed = new URL(url);
  parsed.pathname = `/${database}`;
  return parsed.toString();
}

interface Fixture {
  name: string;
  owner: pg.Pool;
  runtime: pg.Pool;
  urls: { owner: string; runtime: string };
}

let server: pg.Pool;
const fixtures: Fixture[] = [];
const worlds: World[] = [];

beforeAll(() => {
  const adminUrl = process.env["CBOARD_PG_ADMIN_URL"];
  if (!adminUrl) throw new Error("CBOARD_PG_ADMIN_URL is required");
  server = new pg.Pool({ connectionString: adminUrl, max: 2 });
});

afterAll(async () => {
  for (const w of worlds) await w.close();
  for (const fx of fixtures) {
    await Promise.all([fx.owner.end(), fx.runtime.end()]);
    await dropDatabaseAfterClose(server, fx.name);
  }
  await server.end();
}, 120_000);

async function createDatabase(): Promise<Fixture> {
  const name = `cboard_mig3_${randomBytes(6).toString("hex")}`;
  const urls = setupUrls();
  await server.query(`CREATE DATABASE ${name} OWNER cboard_migrator`);
  await server.query(`REVOKE ALL ON DATABASE ${name} FROM PUBLIC`);
  await server.query(`GRANT CONNECT ON DATABASE ${name} TO cboard_runtime`);
  const fx: Fixture = {
    name,
    owner: new pg.Pool({ connectionString: withDatabase(urls.owner, name), max: 4 }),
    runtime: new pg.Pool({ connectionString: withDatabase(urls.runtime, name), max: 2 }),
    urls: { owner: withDatabase(urls.owner, name), runtime: withDatabase(urls.runtime, name) },
  };
  fixtures.push(fx);
  return fx;
}

async function at002(): Promise<{ fx: Fixture; w: World }> {
  const fx = await createDatabase();
  await migrate(fx.owner, { target: AT_002 });
  const w = await World.create(undefined, {}, fx.urls);
  worlds.push(w);
  return { fx, w };
}

interface SourceSeed {
  locator: { kind: "url" | "file" | "text"; value: string };
  identifiers: { doi?: string; arxiv?: string };
}

/**
 * Legacy rows written as the owner in one transaction: the AddSource operation now refuses
 * the invalid identifiers and credentialed locators these tests need to seed, and the pre-003
 * schema has no source_identities table for it to use.
 */
async function addSource(w: World, seed: SourceSeed, text = "body"): Promise<Uuid> {
  const sourceId = newId();
  const snapshotId = newId();
  const operationId = newId();
  const principal = { kind: "human" as const, id: w.human.id };
  await new Db(w.owner).tx("READ COMMITTED", async (tx) => {
    const commitId = newId();
    await tx.insertCommit(
      {
        id: commitId,
        workspace_id: w.workspace,
        operation_ids: [operationId],
        actor: principal,
        on_behalf_of: w.human.id,
        job_id: null,
        authority_ref: null,
        effect: "active_graph",
      },
      await tx.allocateSequence(w.workspace),
    );
    await tx.insertOperation({
      operation_id: operationId,
      workspace_id: w.workspace,
      actor_id: w.human.id,
      idempotency_key: null,
      request_digest: null,
      name: "AddSource",
      outcome: "ACCEPTED",
      receipt: {},
      commit_id: commitId,
      parent_operation_id: null,
      envelope: {},
    });
    const base = { created_by: principal, created_operation_id: operationId };
    await tx.insertRevision({
      ...base,
      workspace_id: w.workspace,
      kind: "SourceSnapshot",
      id: snapshotId,
      revision: 1,
      content: {
        source_id: sourceId,
        retrieved_at: "2026-10-26T00:00:00Z",
        content_hash: createHash("sha256").update(text).digest("hex"),
        parser_version: "p1",
        rights: "test",
        retention_notes: null,
        content: { media_type: "text/plain", text },
      },
    });
    await tx.insertRevision({
      ...base,
      workspace_id: w.workspace,
      kind: "Source",
      id: sourceId,
      revision: 1,
      content: { ...seed, rights: "test", retention_notes: null, latest_snapshot_id: snapshotId },
    });
    await tx.insertHead(w.workspace, "Source", sourceId, 1);
  });
  return sourceId;
}

const HASH_QUERIES = {
  sources: `SELECT md5(coalesce(string_agg(t::text, '|' ORDER BY t::text), '')) AS h FROM sources t`,
  excerpts: `SELECT md5(coalesce(string_agg(t::text, '|' ORDER BY t::text), '')) AS h FROM excerpts t`,
  snapshots: `SELECT md5(coalesce(string_agg(t::text, '|' ORDER BY t::text), '')) AS h
    FROM (SELECT workspace_id, id, source_id, retrieved_at, content_hash, parser_version, rights,
                 retention_notes, media_type, text, created_by, created_operation_id, created_at
          FROM source_snapshots) t`,
};

async function hashes(pool: pg.Pool): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const [k, sql] of Object.entries(HASH_QUERIES)) {
    out[k] = (await pool.query<{ h: string }>(sql)).rows[0]?.h ?? "";
  }
  return out;
}

/** Expected doi claimants (revision 1, identifiers.doi) sorted by source_id. */
function claimants(pairs: [Uuid, string][]) {
  return pairs
    .map(([source_id, raw]) => ({ source_id, revision: 1, field: "identifiers.doi" as const, raw }))
    .sort((x, y) => (x.source_id < y.source_id ? -1 : 1));
}

async function migrationFailure(fx: Fixture): Promise<pg.DatabaseError> {
  try {
    await migrate(fx.owner);
  } catch (error) {
    return error as pg.DatabaseError;
  }
  throw new Error("expected migration 003 to fail");
}

async function assertStoppedAt002(fx: Fixture, before: Record<string, string>) {
  const history = await fx.owner.query<{ name: string }>(
    `SELECT name FROM schema_migrations ORDER BY name`,
  );
  expect(history.rows.map((r) => r.name)).toEqual(["001_init.sql", AT_002]);
  const table = await fx.owner.query<{ t: string | null }>(
    `SELECT to_regclass('source_identities') AS t`,
  );
  expect(table.rows[0]?.t).toBeNull();
  expect(await hashes(fx.owner)).toEqual(before);
}

describe("NORM ts/sql parity", () => {
  it("NORM_ts_sql_parity: every shared vector matches cboard_normalize_identity", async () => {
    const fx = await createDatabase();
    await migrate(fx.owner);
    for (const v of VECTORS) {
      const r = await fx.owner.query<{ n: string | null }>(
        `SELECT cboard_normalize_identity($1, $2) AS n`,
        [v.scheme, v.raw],
      );
      expect({ ...v, got: r.rows[0]?.n }).toEqual({ ...v, got: v.expected });
      if (v.expected !== null) {
        const twice = await fx.owner.query<{ n: string | null }>(
          `SELECT cboard_normalize_identity($1, cboard_normalize_identity($1, $2)) AS n`,
          [v.scheme, v.raw],
        );
        expect({ ...v, twice: twice.rows[0]?.n }).toEqual({ ...v, twice: v.expected });
      }
    }
  });
});

describe("MIG003 backfill", () => {
  it("MIG003_populated_upgrade: backfills identities and leaves canonical rows untouched", async () => {
    const { fx, w } = await at002();
    const doi = await addSource(w, {
      locator: { kind: "text", value: "t" },
      identifiers: { doi: "10.1000/ABC" },
    });
    const arxiv = await addSource(w, {
      locator: { kind: "file", value: "a.pdf" },
      identifiers: { arxiv: "arXiv:2101.00001v2" },
    });
    const url = await addSource(w, {
      locator: { kind: "url", value: "HTTPS://Example.com:443/p#f" },
      identifiers: {},
    });
    const doiUrl = await addSource(w, {
      locator: { kind: "url", value: "https://doi.org/10.5555/XYZ" },
      identifiers: {},
    });
    await addSource(w, { locator: { kind: "text", value: "t" }, identifiers: {} });
    await addSource(w, { locator: { kind: "file", value: "f.txt" }, identifiers: {} });
    const before = await hashes(fx.owner);

    await migrate(fx.owner);

    expect(await hashes(fx.owner)).toEqual(before);
    const rows = await fx.owner.query(
      `SELECT i.scheme, i.value, i.source_id, i.origin,
              i.created_operation_id = s.created_operation_id AS op_ok
         FROM source_identities i JOIN sources s
           ON s.workspace_id = i.workspace_id AND s.id = i.source_id
         ORDER BY i.scheme, i.value`,
    );
    const row = (scheme: string, value: string, source_id: Uuid) => ({
      scheme,
      value,
      source_id,
      origin: "migration_003",
      op_ok: true,
    });
    expect(rows.rows).toEqual([
      row("arxiv", "2101.00001", arxiv),
      row("doi", "10.1000/abc", doi),
      row("doi", "10.5555/xyz", doiUrl),
      row("url", "https://doi.org/10.5555/XYZ", doiUrl),
      row("url", "https://example.com/p", url),
    ]);
  });

  async function failingCase(seeds: SourceSeed[]) {
    const { fx, w } = await at002();
    const ids: Uuid[] = [];
    for (const seed of seeds) ids.push(await addSource(w, seed));
    const before = await hashes(fx.owner);
    const error = await migrationFailure(fx);
    await assertStoppedAt002(fx, before);
    return { fx, w, ids, error };
  }

  it("MIG003_ambiguous_stops_with_report: DOIs differing only by case", async () => {
    const { fx, w, ids, error } = await failingCase([
      { locator: { kind: "text", value: "a" }, identifiers: { doi: "10.1000/ABC" } },
      { locator: { kind: "text", value: "b" }, identifiers: { doi: "10.1000/abc" } },
    ]);
    expect(error.message).toBe("migration 003: source identity repair required");
    const expected: Mig003Report = {
      issue_count: 1,
      issues: [
        {
          kind: "ambiguous",
          workspace_id: w.workspace,
          scheme: "doi",
          normalized: "10.1000/abc",
          claimants: claimants([
            [ids[0] as Uuid, "10.1000/ABC"],
            [ids[1] as Uuid, "10.1000/abc"],
          ]),
        },
      ],
      truncated: false,
    };
    expect(JSON.parse(error.detail ?? "null")).toEqual(expected);
    expect(await preflightMig003(fx.owner)).toEqual(expected);
  });

  it("MIG003_invalid_stops_with_report: a non-null raw that normalizes to NULL", async () => {
    const { fx, w, ids, error } = await failingCase([
      { locator: { kind: "text", value: "a" }, identifiers: { doi: "not a doi" } },
      { locator: { kind: "url", value: "https://exämple.com/x" }, identifiers: {} },
      { locator: { kind: "url", value: "https://doi.org/bad" }, identifiers: {} },
      { locator: { kind: "url", value: "https://example.com/doi.org/bad" }, identifiers: {} },
    ]);
    expect(error.message).toBe("migration 003: source identity repair required");
    const expected: Mig003Report = {
      issue_count: 3,
      issues: [
        {
          kind: "invalid",
          workspace_id: w.workspace,
          scheme: "doi",
          field: "locator.value#doi",
          raw: "https://doi.org/bad",
          source_id: ids[2] as Uuid,
        },
        {
          kind: "invalid",
          workspace_id: w.workspace,
          scheme: "doi",
          field: "identifiers.doi",
          raw: "not a doi",
          source_id: ids[0] as Uuid,
        },
        {
          kind: "invalid",
          workspace_id: w.workspace,
          scheme: "url",
          field: "locator.value",
          raw: "https://exämple.com/x",
          source_id: ids[1] as Uuid,
        },
      ],
      truncated: false,
    };
    expect(JSON.parse(error.detail ?? "null")).toEqual(expected);
    expect(await preflightMig003(fx.owner)).toEqual(expected);
  });

  it("MIG003_report_redacts_url_credentials: userinfo never appears in the report", async () => {
    const { fx, w, ids, error } = await failingCase([
      { locator: { kind: "url", value: "https://user:secret@exämple.com/x" }, identifiers: {} },
    ]);
    const expected: Mig003Report = {
      issue_count: 1,
      issues: [
        {
          kind: "invalid",
          workspace_id: w.workspace,
          scheme: "url",
          field: "locator.value",
          raw: "https://***@exämple.com/x",
          source_id: ids[0] as Uuid,
        },
      ],
      truncated: false,
    };
    expect(error.detail ?? "").not.toContain("secret");
    expect(JSON.parse(error.detail ?? "null")).toEqual(expected);
    expect(await preflightMig003(fx.owner)).toEqual(expected);
  });

  it("MIG003_preflight_matches_migration: clean 002 preflight writes nothing and installs nothing", async () => {
    const { fx, w } = await at002();
    await addSource(w, {
      locator: { kind: "text", value: "a" },
      identifiers: { doi: "10.1000/abc" },
    });
    const catalog = `SELECT (SELECT count(*) FROM pg_proc WHERE proname LIKE 'cboard_%') AS procs,
        (SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE n.nspname = 'public') AS rels,
        (SELECT count(*) FROM pg_class WHERE relname LIKE 'mig003%') AS temps`;
    const before = await fx.owner.query(catalog);
    const beforeHashes = await hashes(fx.owner);
    expect(await preflightMig003(fx.owner)).toEqual({
      issue_count: 0,
      issues: [],
      truncated: false,
    });
    expect((await fx.owner.query(catalog)).rows).toEqual(before.rows);
    expect(await hashes(fx.owner)).toEqual(beforeHashes);
    const history = await fx.owner.query<{ n: number }>(
      `SELECT count(*)::int AS n FROM schema_migrations`,
    );
    expect(history.rows[0]?.n).toBe(2);
  });
});

describe("MIG003 head revision and CLI", () => {
  it("MIG003_head_revision_only: only the head revision's identifiers are reserved", async () => {
    const { fx, w } = await at002();
    const sourceId = await addSource(w, {
      locator: { kind: "text", value: "t" },
      identifiers: { doi: "10.1000/OLD-A" },
    });
    // Trusted owner-level fixture: revision 2 carries different identifiers and becomes HEAD.
    await fx.owner.query(
      `INSERT INTO sources (workspace_id, id, revision, locator, identifiers, rights,
         retention_notes, latest_snapshot_id, created_by, created_operation_id)
       SELECT workspace_id, id, 2, locator, '{"doi": "10.1000/NEW-B"}'::jsonb, rights,
         retention_notes, latest_snapshot_id, created_by, created_operation_id
       FROM sources WHERE id = $1 AND revision = 1`,
      [sourceId],
    );
    await fx.owner.query(`UPDATE source_heads SET revision = 2 WHERE id = $1`, [sourceId]);
    const before = await hashes(fx.owner);
    await migrate(fx.owner);
    const rows = await fx.owner.query(`SELECT scheme, value, source_id FROM source_identities`);
    expect(rows.rows).toEqual([{ scheme: "doi", value: "10.1000/new-b", source_id: sourceId }]);
    expect(await hashes(fx.owner)).toEqual(before);
  });

  const root = fileURLToPath(new URL("../../", import.meta.url));
  function runCli(ownerUrl: string): { status: number | null; stdout: string; stderr: string } {
    const npmCli = process.env["npm_execpath"];
    const args = npmCli
      ? [npmCli, "run", "--silent", "migrate", "--", "--check", "003"]
      : ["packages/postgres/dist/cli.js", "--check", "003"];
    const result = spawnSync(process.execPath, args, {
      cwd: root,
      env: { ...process.env, CBOARD_PG_OWNER_URL: ownerUrl },
      encoding: "utf8",
    });
    return { status: result.status, stdout: result.stdout, stderr: result.stderr };
  }

  async function snapshot(fx: Fixture) {
    const q = async (sql: string): Promise<Record<string, unknown>[]> =>
      (await fx.owner.query<Record<string, unknown>>(sql)).rows;
    return {
      history: await q(`SELECT name, applied_at FROM schema_migrations ORDER BY name`),
      functions:
        await q(`SELECT proname FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace
                          WHERE n.nspname = 'public' ORDER BY proname`),
      relations:
        await q(`SELECT c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                          WHERE n.nspname = 'public' ORDER BY c.relname`),
      hashes: await hashes(fx.owner),
    };
  }

  it("MIG003_cli_preflight: valid fixture exits 0, fixture with issues exits 1, nothing is written", async () => {
    const good = await at002();
    await addSource(good.w, {
      locator: { kind: "url", value: "https://example.com/a" },
      identifiers: { doi: "10.1000/abc" },
    });
    const goodBefore = await snapshot(good.fx);
    const ok = runCli(good.fx.urls.owner);
    expect(ok.status).toBe(0);
    expect(JSON.parse(ok.stdout)).toEqual({ issue_count: 0, issues: [], truncated: false });
    expect(await snapshot(good.fx)).toEqual(goodBefore);
    expect(goodBefore.functions.map((f) => f["proname"])).not.toContain(
      "cboard_normalize_identity",
    );

    const bad = await at002();
    const a = await addSource(bad.w, {
      locator: { kind: "text", value: "a" },
      identifiers: { doi: "10.1000/ABC" },
    });
    const b = await addSource(bad.w, {
      locator: { kind: "text", value: "b" },
      identifiers: { doi: "10.1000/abc" },
    });
    const badBefore = await snapshot(bad.fx);
    const failed = runCli(bad.fx.urls.owner);
    expect(failed.status).toBe(1);
    expect(JSON.parse(failed.stdout)).toEqual({
      issue_count: 1,
      issues: [
        {
          kind: "ambiguous",
          workspace_id: bad.w.workspace,
          scheme: "doi",
          normalized: "10.1000/abc",
          claimants: claimants([
            [a, "10.1000/ABC"],
            [b, "10.1000/abc"],
          ]),
        },
      ],
      truncated: false,
    });
    expect(await snapshot(bad.fx)).toEqual(badBefore);
  });
});

describe("INGEST ingestion_requests state machine", () => {
  type Claim = Awaited<ReturnType<typeof claim>>;

  async function setup() {
    const fx = await createDatabase();
    await migrate(fx.owner);
    return fx;
  }

  async function claim(pool: pg.Pool) {
    const ids = {
      ws: newId(),
      principal: newId(),
      op: newId(),
      lease: newId(),
      key: `k-${newId()}`,
    };
    await pool.query(
      `INSERT INTO ingestion_requests (workspace_id, principal_id, idempotency_key,
         request_fingerprint, operation_id, state, lease_token, lease_expires_at)
       VALUES ($1, $2, $3, 'fp', $4, 'claimed', $5, now() + interval '1 minute')`,
      [ids.ws, ids.principal, ids.key, ids.op, ids.lease],
    );
    return ids;
  }

  const where = `WHERE workspace_id = $1 AND principal_id = $2 AND idempotency_key = $3`;
  const key = (c: Claim) => [c.ws, c.principal, c.key];

  const freeze = (pool: pg.Pool, c: Claim, lease: Uuid) =>
    pool.query(
      `UPDATE ingestion_requests
          SET state = 'frozen', lease_token = NULL, lease_expires_at = NULL,
              frozen_envelope = '{"a":1}', frozen_raw_content = '\\x0102', updated_at = now()
        ${where} AND lease_token = $4 AND state = 'claimed'`,
      [...key(c), lease],
    );

  it("INGEST_claimed_to_frozen_clears_lease_in_one_cas", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    expect((await freeze(fx.runtime, c, c.lease)).rowCount).toBe(1);
    const row = await fx.runtime.query(
      `SELECT state, lease_token, lease_expires_at FROM ingestion_requests ${where}`,
      key(c),
    );
    expect(row.rows).toEqual([{ state: "frozen", lease_token: null, lease_expires_at: null }]);
  });

  it("INGEST_claimed_to_failed_clears_lease_in_one_cas", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    const r = await fx.runtime.query(
      `UPDATE ingestion_requests
          SET state = 'failed', lease_token = NULL, lease_expires_at = NULL,
              failure = '{"code":"FETCH_TIMEOUT"}'
        ${where} AND lease_token = $4 AND state = 'claimed'`,
      [...key(c), c.lease],
    );
    expect(r.rowCount).toBe(1);
    await expect(
      fx.runtime.query(`UPDATE ingestion_requests SET failure = '{}' ${where}`, key(c)),
    ).rejects.toMatchObject({ code: "23000" });
  });

  it("INGEST_stale_owner_write_affects_zero_rows", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    expect((await freeze(fx.runtime, c, newId())).rowCount).toBe(0);
    expect((await freeze(fx.runtime, c, c.lease)).rowCount).toBe(1);
    expect((await freeze(fx.runtime, c, c.lease)).rowCount).toBe(0);
  });

  it("INGEST_lease_takeover_stays_claimed", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    const r = await fx.runtime.query(
      `UPDATE ingestion_requests
          SET lease_token = $4, lease_expires_at = now() + interval '2 minutes' ${where}`,
      [...key(c), newId()],
    );
    expect(r.rowCount).toBe(1);
  });

  it("INGEST_frozen_content_and_identity_are_immutable", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    await freeze(fx.runtime, c, c.lease);
    for (const set of [
      `frozen_envelope = '{"a":2}'`,
      `frozen_raw_content = '\\x03'`,
      `request_fingerprint = 'other'`,
      `operation_id = '${newId()}'`,
      `state = 'failed'`,
    ]) {
      await expect(
        fx.runtime.query(`UPDATE ingestion_requests SET ${set} ${where}`, key(c)),
      ).rejects.toMatchObject({ code: expect.stringMatching(/^23/) as unknown });
    }
    await expect(
      fx.runtime.query(`DELETE FROM ingestion_requests ${where}`, key(c)),
    ).rejects.toMatchObject({ code: "42501" });
  });

  it("INGEST_lease_must_be_fully_cleared_outside_claimed_and_raw_needs_envelope", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    const check = { code: "23514" };
    await expect(
      fx.runtime.query(
        `UPDATE ingestion_requests SET state = 'frozen', lease_expires_at = NULL,
           frozen_envelope = '{"a":1}' ${where}`,
        key(c),
      ),
    ).rejects.toMatchObject(check);
    await expect(
      fx.runtime.query(
        `UPDATE ingestion_requests SET state = 'failed', lease_expires_at = NULL,
           failure = '{"code":"FETCH_TIMEOUT"}' ${where}`,
        key(c),
      ),
    ).rejects.toMatchObject(check);
    await expect(
      fx.runtime.query(
        `UPDATE ingestion_requests SET frozen_raw_content = '\\x01' ${where}`,
        key(c),
      ),
    ).rejects.toMatchObject(check);
    await expect(
      fx.runtime.query(
        `INSERT INTO ingestion_requests (workspace_id, principal_id, idempotency_key,
           request_fingerprint, operation_id, state, lease_token, lease_expires_at,
           frozen_raw_content)
         VALUES ($1, $2, 'other', 'fp', $3, 'claimed', $4, now(), '\\x01')`,
        [c.ws, c.principal, newId(), newId()],
      ),
    ).rejects.toMatchObject(check);
    // The valid CAS still works after the rejected attempts.
    expect((await freeze(fx.runtime, c, c.lease)).rowCount).toBe(1);
  });

  it("INGEST_committed_is_terminal_except_updated_at", async () => {
    const fx = await setup();
    const c = await claim(fx.runtime);
    await expect(
      fx.runtime.query(`UPDATE ingestion_requests SET state = 'committed' ${where}`, key(c)),
    ).rejects.toMatchObject({ code: expect.stringMatching(/^23/) as unknown });
    await freeze(fx.runtime, c, c.lease);
    await fx.runtime.query(`UPDATE ingestion_requests SET state = 'committed' ${where}`, key(c));
    await fx.runtime.query(`UPDATE ingestion_requests SET updated_at = now() ${where}`, key(c));
    for (const set of [
      `state = 'frozen'`,
      `frozen_envelope = '{"a":9}'`,
      `frozen_raw_content = NULL`,
    ]) {
      await expect(
        fx.runtime.query(`UPDATE ingestion_requests SET ${set} ${where}`, key(c)),
      ).rejects.toMatchObject({ code: expect.stringMatching(/^23/) as unknown });
    }
  });
});
