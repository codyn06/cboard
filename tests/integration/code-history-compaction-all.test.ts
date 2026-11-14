import { readFileSync } from "node:fs";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId } from "@cboard/contracts";
import { compactAll } from "../../scripts/hosted/compact-code-history-all.js";
import { World } from "./harness.js";

// Weekly compaction of every eligible project (scripts/backup/compact-ci.js, backup.yml).
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const repo = (rev: number) => ({
  kind: "repo",
  repo: "all",
  commit: "a".repeat(40),
  path: "src/a.ts",
  startLine: rev,
  endLine: rev + 1,
});

/** A code-synced project: repository + symbol heads at revision `revs`, revisions 1..revs-1 superseded. */
async function seed(opts: {
  ns: string;
  revs: number;
  owner?: boolean;
  archived?: boolean;
  extraOwner?: { id: string; createdAt: string };
}) {
  const project = newId();
  const owner = newId();
  const c = await w.owner.connect();
  try {
    await c.query("BEGIN");
    await c.query("SET CONSTRAINTS ALL DEFERRED");
    await c.query("INSERT INTO users(id,email,created_at) VALUES($1,$2,'2026-01-02')", [
      owner,
      `${owner}@example.org`,
    ]);
    await c.query("INSERT INTO projects VALUES($1,'All','private',$2)", [project, owner]);
    if (opts.owner !== false)
      await c.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, owner]);
    else await c.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, owner]);
    if (opts.extraOwner) {
      await c.query("INSERT INTO users(id,email,created_at) VALUES($1,$2,$3)", [
        opts.extraOwner.id,
        `${opts.extraOwner.id}@example.org`,
        opts.extraOwner.createdAt,
      ]);
      await c.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [
        project,
        opts.extraOwner.id,
      ]);
    }
    await c.query("INSERT INTO graph_sequences VALUES($1,1000)", [project]);
    await c.query(
      "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,'c1',$2,'d','{}',1)",
      [project, owner],
    );
    for (const [key, type] of [
      ["repo", "repository"],
      ["sym", "symbol"],
    ] as const) {
      const id = newId();
      await c.query("INSERT INTO graph_node_heads VALUES($1,$2,$3)", [project, id, opts.revs]);
      await c.query("INSERT INTO graph_identities VALUES($1,$2,$3,$4)", [
        project,
        id,
        opts.ns,
        key,
      ]);
      for (let rev = 1; rev <= opts.revs; rev++) {
        await c.query(
          `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
           VALUES($1,$2,$3::int,$4,$5,'',ARRAY[]::text[],$6,$7,'{}','extracted','active',$8,'c1',$3::int::bigint)`,
          [project, id, rev, type, `${key} ${String(rev)}`, opts.ns, key, owner],
        );
        await c.query("INSERT INTO graph_node_provenance VALUES($1,$2,$3,0,$4)", [
          project,
          id,
          rev,
          repo(rev),
        ]);
      }
    }
    if (opts.archived)
      await c.query(
        "UPDATE projects SET archived_at=now(), archived_visibility='private', visibility='private' WHERE id=$1",
        [project],
      );
    await c.query("COMMIT");
  } catch (error) {
    await c.query("ROLLBACK");
    throw error;
  } finally {
    c.release();
  }
  return { project, owner };
}

const NS = (c: string) => "code:" + c.repeat(32);
const num = async (sql: string, project: string) =>
  Number((await w.owner.query<{ n: string }>(sql, [project])).rows[0]?.n);
const state = async (project: string) => ({
  nodes: await num("SELECT count(*) n FROM graph_nodes WHERE project_id=$1", project),
  heads: JSON.stringify(
    (
      await w.owner.query(
        "SELECT id,revision FROM graph_node_heads WHERE project_id=$1 ORDER BY id",
        [project],
      )
    ).rows,
  ),
  receipts: await num("SELECT count(*) n FROM graph_code_compactions WHERE project_id=$1", project),
});

it("compacts every eligible project, skips ownerless and archived ones, and is idempotent", async () => {
  // Two owners: the earlier-created user must be chosen.
  const earlier = newId();
  const a = await seed({
    ns: NS("a"),
    revs: 4,
    extraOwner: { id: earlier, createdAt: "2026-01-01" },
  });
  const b = await seed({ ns: NS("b"), revs: 3 });
  const ownerless = await seed({ ns: NS("c"), revs: 3, owner: false });
  const archived = await seed({ ns: NS("d"), revs: 3, archived: true });
  const clean = await seed({ ns: NS("e"), revs: 1 });
  const mine = [a, b, ownerless, archived, clean].map((p) => p.project);
  const before = new Map<string, Awaited<ReturnType<typeof state>>>();
  for (const p of [a, b, ownerless, archived, clean]) before.set(p.project, await state(p.project));
  const was = (project: string) => before.get(project) as Awaited<ReturnType<typeof state>>;

  // Dry run: read-only report only; no receipts, no row changes, no vacuum.
  const dry = await compactAll(w.owner, { dryRun: true, projectIds: mine });
  expect(dry).toMatchObject({
    dryRun: true,
    vacuum: "skipped",
    failed: 0,
  });
  // The archived fixture is counted (other test files may add more) and never listed.
  expect(dry.archivedSkipped).toBeGreaterThanOrEqual(1);
  const dryById = Object.fromEntries(dry.projects.map((p) => [p.projectId, p]));
  expect(dryById[a.project]).toMatchObject({ status: "would_compact", ownerId: earlier });
  expect(dryById[b.project]).toMatchObject({ status: "would_compact", ownerId: b.owner });
  expect(dryById[ownerless.project]?.status).toBe("skipped_no_owner");
  expect(dryById[archived.project]).toBeUndefined();
  expect(dryById[clean.project]).toBeUndefined();
  for (const p of [a, b, ownerless, archived, clean])
    expect(await state(p.project)).toEqual(was(p.project));

  // Execute.
  const run = await compactAll(w.owner, { projectIds: mine });
  expect(run).toMatchObject({ dryRun: false, vacuum: "done", failed: 0 });
  const byId = Object.fromEntries(run.projects.map((p) => [p.projectId, p]));
  expect(byId[a.project]).toMatchObject({ status: "compacted", ownerId: earlier });
  // 2 identities x (revs - 1) superseded revisions each.
  expect(byId[a.project]?.counts).toMatchObject({ nodeRevisions: 6 });
  expect(byId[b.project]?.counts).toMatchObject({ nodeRevisions: 4 });
  expect(byId[ownerless.project]?.status).toBe("skipped_no_owner");
  expect(run.databaseBytesBefore).toBeGreaterThan(0);
  expect(run.databaseBytesAfter).toBeGreaterThan(0);
  const afterA = await state(a.project);
  expect(afterA.nodes).toBe(was(a.project).nodes - 6);
  expect(afterA.heads).toBe(was(a.project).heads);
  expect((await state(b.project)).heads).toBe(was(b.project).heads);
  for (const p of [ownerless, archived, clean])
    expect(await state(p.project)).toEqual(was(p.project));

  // Second run finds nothing.
  const again = await compactAll(w.owner, { projectIds: mine });
  expect(again.projects.map((p) => p.status)).toEqual(["skipped_no_owner"]);
  expect(again).toMatchObject({ failed: 0, vacuum: "done" });
});

it("keeps going when one project fails and reports it", async () => {
  const bad = await seed({ ns: NS("f"), revs: 3 });
  const good = await seed({ ns: NS("1"), revs: 3 });
  // A pool whose client rejects the compaction call for one project only.
  const wrapped = {
    query: w.owner.query.bind(w.owner),
    connect: async () => {
      const client = await w.owner.connect();
      const original = client.query.bind(client) as (...args: unknown[]) => Promise<unknown>;
      (client as unknown as { query: unknown }).query = (...args: unknown[]) => {
        const values = args[1] as unknown[] | undefined;
        if (String(args[0]).includes("cboard_compact_code_history") && values?.[1] === bad.project)
          return Promise.reject(new Error("boom"));
        return original(...args);
      };
      return client;
    },
  };
  const run = await compactAll(wrapped as never, { projectIds: [bad.project, good.project] });
  const byId = Object.fromEntries(run.projects.map((p) => [p.projectId, p]));
  expect(byId[bad.project]).toMatchObject({ status: "failed", error: "boom" });
  expect(byId[good.project]?.status).toBe("compacted");
  expect(run.failed).toBe(1);
  expect((await state(bad.project)).nodes).toBe(6);
});

it("wires the weekly workflow: compaction after the backup upload, dry-run aware", () => {
  const yml = readFileSync(new URL("../../.github/workflows/backup.yml", import.meta.url), "utf8");
  const steps = yml.split(/^ {6}- /m);
  const upload = steps.findIndex((s) => s.startsWith("name: Upload the encrypted backup"));
  const compact = steps.findIndex((s) => s.startsWith("name: Compact imported code history"));
  expect(upload).toBeGreaterThan(0);
  expect(compact).toBeGreaterThan(upload);
  expect(compact).toBe(steps.length - 1);
  const step = steps[compact] ?? "";
  expect(step).toContain("npm run backup:compact:ci -- --dry-run");
  expect(step).toMatch(/SUPABASE_MIGRATOR_PASSWORD/);
  expect(step).not.toMatch(/continue-on-error|if: always|failure\(\)/);
  expect(yml).toMatch(/timeout-minutes: (?:[3-9]\d|\d{3})/);
});
