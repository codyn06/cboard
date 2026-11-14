import { randomBytes } from "node:crypto";
import type pg from "pg";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId } from "@cboard/contracts";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService } from "@cboard/graph";
import { dryRunReport } from "../../scripts/hosted/compact-code-history-lib.js";
import { World } from "./harness.js";

// ADR 0003 guards: trigger bypass limits, cross-project isolation, ambiguity parity between the
// SQL function and the read-only report, rollback, and the contribution/compaction lock key.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const NS = "code:" + "a".repeat(32);
const NS_NO_REPO = "code:" + "d".repeat(32);
const NS_UNKNOWN = "code:" + "c".repeat(32);
const repo = (path: string, rev: number) => ({
  kind: "repo",
  repo: "guards",
  commit: "a".repeat(40),
  path,
  startLine: rev,
  endLine: rev + 1,
});
const urlLoc = { kind: "url", ref: "https://example.org/x" };

interface NodeSpec {
  key: string | null;
  ns: string;
  type?: string;
  revs: number;
  identity?: boolean;
  /** provenance per revision number; default one repo locator */
  prov?: (rev: number) => object[];
}
interface EdgeSpec {
  from: string;
  to: string;
  revs: number;
  ctx?: string | null;
  prov?: (rev: number) => object[];
}

/** Direct fixture rows as the migration owner; every revision belongs to contribution c1. */
async function seed(
  nodes: Record<string, NodeSpec>,
  edges: Record<string, EdgeSpec>,
): Promise<{ project: string; owner: string; ids: Record<string, string> }> {
  const owner = newId();
  const project = newId();
  const ids: Record<string, string> = {};
  for (const name of [...Object.keys(nodes), ...Object.keys(edges)]) ids[name] = newId();
  const c: pg.PoolClient = await w.owner.connect();
  try {
    await c.query("BEGIN");
    await c.query("SET CONSTRAINTS ALL DEFERRED");
    await c.query("INSERT INTO users(id,email) VALUES($1,$2)", [owner, `${owner}@example.org`]);
    await c.query("INSERT INTO projects VALUES($1,'Guards','private',$2)", [project, owner]);
    await c.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, owner]);
    await c.query("INSERT INTO graph_sequences VALUES($1,1000)", [project]);
    await c.query(
      "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,'c1',$2,'d','{}',1)",
      [project, owner],
    );
    for (const [name, n] of Object.entries(nodes)) {
      const id = ids[name] as string;
      await c.query("INSERT INTO graph_node_heads VALUES($1,$2,$3)", [project, id, n.revs]);
      if (n.identity !== false && n.key !== null)
        await c.query("INSERT INTO graph_identities VALUES($1,$2,$3,$4)", [
          project,
          id,
          n.ns,
          n.key,
        ]);
      for (let r = 1; r <= n.revs; r++) {
        await c.query(
          `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
           VALUES($1,$2,$3::int,$4,$5,'',ARRAY[]::text[],$6,$7,'{}','extracted','active',$8,'c1',$3::int::bigint)`,
          [project, id, r, n.type ?? "symbol", `${name} ${String(r)}`, n.ns, n.key, owner],
        );
        const prov = n.prov ? n.prov(r) : [repo(`src/${name}.ts`, r)];
        for (const [i, locator] of prov.entries())
          await c.query("INSERT INTO graph_node_provenance VALUES($1,$2,$3,$4,$5)", [
            project,
            id,
            r,
            i,
            locator,
          ]);
      }
    }
    for (const [name, e] of Object.entries(edges)) {
      const id = ids[name] as string;
      await c.query("INSERT INTO graph_edge_heads VALUES($1,$2,$3)", [project, id, e.revs]);
      for (let r = 1; r <= e.revs; r++) {
        const props = e.ctx === null ? {} : { contextNamespace: e.ctx ?? NS };
        await c.query(
          `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
           VALUES($1,$2,$3::int,'calls',$4,$5,$6,'inferred','active',$7,'c1',$3::int::bigint)`,
          [project, id, r, ids[e.from], ids[e.to], props, owner],
        );
        const prov = e.prov ? e.prov(r) : [repo(`src/${name}.ts`, r)];
        for (const [i, locator] of prov.entries())
          await c.query("INSERT INTO graph_edge_provenance VALUES($1,$2,$3,$4,$5)", [
            project,
            id,
            r,
            i,
            locator,
          ]);
      }
    }
    await c.query("COMMIT");
  } catch (error) {
    await c.query("ROLLBACK");
    throw error;
  } finally {
    c.release();
  }
  return { project, owner, ids };
}

const sym = (key: string, revs: number, extra: Partial<NodeSpec> = {}): NodeSpec => ({
  key,
  ns: NS,
  revs,
  ...extra,
});
const NODES: Record<string, NodeSpec> = {
  repo: { key: "repo", ns: NS, type: "repository", revs: 1 },
  alpha: sym("alpha", 3), // 2 candidates
  beta: sym("beta", 2, { prov: (r) => (r === 1 ? [repo("b", 1), urlLoc] : [repo("b", r)]) }), // non_repo_provenance
  gamma: sym("gamma", 2, { identity: false }), // head has no identity: identity_unconfirmed_or_head_unowned
  delta: { key: null, ns: NS, revs: 2 }, // no_client_key
  eps: sym("eps", 2, { prov: (r) => (r === 1 ? [] : [repo("e", r)]) }), // no_provenance
  orphanNs: { key: "o", ns: NS_NO_REPO, revs: 2 }, // namespace_without_repository_head
  legacy: { key: "l", ns: "code:legacy", revs: 2 }, // namespace_not_code_sync
  claim: { key: null, ns: "default", type: "claim", revs: 2 }, // knowledge: never touched
};
const EDGES: Record<string, EdgeSpec> = {
  e1: { from: "alpha", to: "beta", revs: 3 }, // 2 candidates
  endpointOut: { from: "alpha", to: "gamma", revs: 2 }, // endpoint_not_owned
  ctxUnknown: { from: "alpha", to: "beta", revs: 2, ctx: NS_UNKNOWN }, // context_namespace_unknown
  nonRepo: {
    from: "alpha",
    to: "beta",
    revs: 2,
    prov: (r) => (r === 1 ? [urlLoc] : [repo("n", r)]),
  }, // non_repo_provenance
  noCtx: { from: "alpha", to: "beta", revs: 2, ctx: null }, // no_context_namespace
  noProv: { from: "alpha", to: "beta", revs: 2, prov: (r) => (r === 1 ? [] : [repo("p", r)]) },
};

const scalar = async (sql: string, values: unknown[]) =>
  Number((await w.owner.query<{ n: string }>(sql, values)).rows[0]?.n);
const nonHeadNodes = (project: string) =>
  scalar(
    `SELECT count(*) n FROM graph_nodes n JOIN graph_node_heads h USING (project_id,id)
     JOIN graph_node_types t ON t.type=n.type AND t.layer='project_context'
     WHERE n.project_id=$1 AND h.revision<>n.revision`,
    [project],
  );
const nonHeadEdges = (project: string) =>
  scalar(
    `SELECT count(*) n FROM graph_edges e JOIN graph_edge_heads h USING (project_id,id)
     WHERE e.project_id=$1 AND h.revision<>e.revision`,
    [project],
  );
const fingerprint = async (project: string) =>
  (
    await w.owner.query<{ f: string }>(
      `SELECT concat_ws('|',
        (SELECT count(*) FROM graph_nodes WHERE project_id=$1),
        (SELECT count(*) FROM graph_edges WHERE project_id=$1),
        (SELECT count(*) FROM graph_node_provenance WHERE project_id=$1),
        (SELECT count(*) FROM graph_edge_provenance WHERE project_id=$1),
        (SELECT count(*) FROM graph_code_retention WHERE project_id=$1),
        (SELECT count(*) FROM graph_code_compactions WHERE project_id=$1)) f`,
      [project],
    )
  ).rows[0]?.f;
const compact = async (actor: string, project: string, dry: boolean) =>
  (
    await w.owner.query<{ r: Record<string, number> }>(
      "SELECT cboard_compact_code_history($1::uuid,$2::uuid,$3) AS r",
      [actor, project, dry],
    )
  ).rows[0]?.r ?? {};

it("excludes ambiguous ownership identically in the SQL function and the read-only report", async () => {
  const { project, owner } = await seed(NODES, EDGES);
  const nodeAmbiguous = {
    non_repo_provenance: 1,
    identity_unconfirmed_or_head_unowned: 1,
    no_client_key: 1,
    no_provenance: 1,
    namespace_without_repository_head: 1,
    namespace_not_code_sync: 1,
  };
  const edgeAmbiguous = {
    endpoint_not_owned: 1,
    context_namespace_unknown: 1,
    non_repo_provenance: 1,
    "no_context_namespace (not code context)": 1,
    no_provenance: 1,
  };
  const client = await w.owner.connect();
  let report;
  try {
    report = await dryRunReport(client, [project]);
  } finally {
    client.release();
  }
  const p = report.projects[0];
  expect(p?.totals).toMatchObject({
    nodeRevisions: 2,
    nodeProvenance: 2,
    edgeRevisions: 2,
    edgeProvenance: 2,
  });
  const reasons = (list: Record<string, unknown>[] | undefined): Record<string, unknown> =>
    Object.fromEntries((list ?? []).map((r) => [String(r["reason"]), r["revisions"]]));
  expect(reasons(p?.ownershipAmbiguities.nodes)).toEqual(nodeAmbiguous);
  expect(reasons(p?.ownershipAmbiguities.edges)).toEqual(edgeAmbiguous);
  expect(Object.values(report.dependencyChecks).every((n) => n === 0)).toBe(true);

  const dry = await compact(owner, project, true);
  expect(dry).toMatchObject({
    nodeRevisions: 2,
    nodeProvenance: 2,
    edgeRevisions: 2,
    edgeProvenance: 2,
  });
  await compact(owner, project, false);
  // What is left behind is exactly what the report called ambiguous (project-context layer), and
  // the knowledge claim keeps both revisions.
  expect(await nonHeadNodes(project)).toBe(Object.values(nodeAmbiguous).reduce((a, b) => a + b));
  expect(await nonHeadEdges(project)).toBe(Object.values(edgeAmbiguous).reduce((a, b) => a + b));
  expect(
    await scalar("SELECT count(*) n FROM graph_nodes WHERE project_id=$1 AND namespace='default'", [
      project,
    ]),
  ).toBe(2);
});

it("keeps the head guard under the bypass and refuses other roles and other projects", async () => {
  const a = await seed(NODES, EDGES);
  const b = await seed(NODES, EDGES);
  const headRow = (project: string) =>
    `DELETE FROM graph_nodes n USING graph_node_heads h WHERE n.project_id='${project}'
     AND h.project_id=n.project_id AND h.id=n.id AND h.revision=n.revision`;
  const nonHeadRow = (project: string) =>
    `DELETE FROM graph_nodes n USING graph_node_heads h WHERE n.project_id='${project}'
     AND h.project_id=n.project_id AND h.id=n.id AND h.revision<>n.revision`;

  // Function owner with the setting for this project: a head row is still refused.
  const own = await w.owner.connect();
  try {
    await own.query("BEGIN");
    await own.query("SELECT set_config('cboard.code_compaction', $1, true)", [a.project]);
    await expect(own.query(headRow(a.project))).rejects.toMatchObject({ code: "23000" });
    await own.query("ROLLBACK");
    // The setting names one project: rows of another project are refused.
    await own.query("BEGIN");
    await own.query("SELECT set_config('cboard.code_compaction', $1, true)", [a.project]);
    await expect(own.query(nonHeadRow(b.project))).rejects.toMatchObject({ code: "23000" });
    await own.query("ROLLBACK");
    // Without the setting nothing is deletable, non-head or not.
    await expect(own.query(nonHeadRow(a.project))).rejects.toMatchObject({ code: "23000" });
  } finally {
    own.release();
  }

  // The runtime role has no DELETE right even with the setting.
  const rt = await w.runtimePool.connect();
  try {
    await rt.query("BEGIN");
    await rt.query("SELECT set_config('cboard.code_compaction', $1, true)", [a.project]);
    await expect(rt.query(nonHeadRow(a.project))).rejects.toMatchObject({ code: "42501" });
    await rt.query("ROLLBACK");
  } finally {
    rt.release();
  }
  expect(await nonHeadNodes(a.project)).toBeGreaterThan(0);
});

it("compacting one project leaves every other project untouched", async () => {
  const a = await seed(NODES, EDGES);
  const b = await seed(NODES, EDGES);
  const beforeB = await fingerprint(b.project);
  const beforeA = await fingerprint(a.project);
  await compact(a.owner, a.project, false);
  expect(await fingerprint(a.project)).not.toBe(beforeA);
  expect(await fingerprint(b.project)).toBe(beforeB);
  expect(
    await scalar("SELECT count(*) n FROM graph_code_retention WHERE project_id=$1", [b.project]),
  ).toBe(0);
  // The owner of one project cannot act on the other.
  await expect(compact(a.owner, b.project, false)).rejects.toMatchObject({ code: "CB403" });
  expect(await fingerprint(b.project)).toBe(beforeB);
});

it("rolls everything back when a delete fails midway: no rows removed, no receipt", async () => {
  const { project, owner } = await seed(NODES, EDGES);
  const before = await fingerprint(project);
  const trigger = `zz_fail_${randomBytes(4).toString("hex")}`;
  await w.owner.query(
    `CREATE OR REPLACE FUNCTION cboard_test_fail_edge_delete() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN RAISE EXCEPTION 'forced failure' USING ERRCODE = 'P0001'; END $$`,
  );
  // Scoped to this project so concurrent test files are unaffected.
  await w.owner.query(
    `CREATE TRIGGER ${trigger} BEFORE DELETE ON graph_edges FOR EACH ROW
     WHEN (OLD.project_id = '${project}') EXECUTE FUNCTION cboard_test_fail_edge_delete()`,
  );
  try {
    await expect(compact(owner, project, false)).rejects.toThrow(/forced failure/);
    expect(await fingerprint(project)).toBe(before);
  } finally {
    await w.owner.query(`DROP TRIGGER ${trigger} ON graph_edges`);
  }
  // Without the failure the same call succeeds and leaves one receipt.
  await compact(owner, project, false);
  expect(
    await scalar(
      "SELECT count(*) n FROM graph_code_compactions WHERE project_id=$1 AND NOT dry_run",
      [project],
    ),
  ).toBe(1);
});

it("serializes compaction with contributions on one canonical lock key", async () => {
  const { project, owner } = await seed(NODES, EDGES);
  const agent = newId();
  const grant = newId();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, owner]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute'],NULL)",
    [grant, agent, project, owner],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(w.runtimePool);
  const service = new ContributionService(w.runtimePool, access);
  const principal = await access.authenticate(`Bearer ${pat.token}`);

  // The access check compares ids as strings, so only the canonical lowercase spelling gets as
  // far as the lock; the service also casts through uuid so the key can never differ.
  await expect(
    service.submitContribution(principal, project.toUpperCase(), { contributionId: newId() }),
  ).rejects.toMatchObject({ status: 404 });

  // Hold the lock exactly as cboard_compact_code_history takes it.
  const holder = await w.owner.connect();
  await holder.query("BEGIN");
  await holder.query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 0))", [
    project,
  ]);
  let done = false;
  const pending = service
    .submitContribution(principal, project, {
      contributionId: newId(),
      nodes: [
        {
          type: "claim",
          title: "Lock key claim",
          provenance: [{ kind: "url" as const, ref: "https://example.org/lock" }],
        },
      ],
    })
    .finally(() => {
      done = true;
    });
  await new Promise((resolve) => setTimeout(resolve, 600));
  expect(done).toBe(false);
  await holder.query("COMMIT");
  holder.release();
  expect((await pending).status).toBe("applied");
});
