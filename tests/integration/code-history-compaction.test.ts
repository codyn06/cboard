import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId } from "@cboard/contracts";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService, GraphReader } from "@cboard/graph";
import { ContextApi, reconcile, type Snapshot } from "@codyn06/cboard";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { dryRunReport } from "../../scripts/hosted/compact-code-history-lib.js";
import { World } from "./harness.js";

// ADR 0003: owner-run compaction of superseded importer-owned code revisions (migration 017).
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const compact = async (actor: string, project: string, dry: boolean) =>
  (
    await w.owner.query<{ r: Record<string, number> }>(
      "SELECT cboard_compact_code_history($1::uuid,$2::uuid,$3) AS r",
      [actor, project, dry],
    )
  ).rows.map((row) => row.r)[0] ?? {};
const count = async (table: string, project: string) =>
  Number(
    (
      await w.owner.query<{ n: string }>(`SELECT count(*) AS n FROM ${table} WHERE project_id=$1`, [
        project,
      ])
    ).rows[0]?.n,
  );
const NS = "code:" + "a".repeat(32);
const NS2 = "code:" + "b".repeat(32);
const loc = (commit: string, path: string, line: number) => ({
  kind: "repo" as const,
  repo: "compaction fixture",
  commit: commit.repeat(40),
  path,
  startLine: line,
  endLine: line + 1,
});
const node = (ns: string, key: string, type: string, body: string, commit: string) => ({
  clientKey: `${ns.slice(5, 9)}-${key}`,
  namespace: ns,
  type,
  title: `${type} ${key} ${ns.slice(5, 9)}`,
  body,
  properties: {},
  provenance: [loc(commit, `src/${key}.ts`, 1)],
  derivation: "extracted" as const,
});
/** Version `v` of a small repository: bodies and edge line ranges change with every version. */
function snapshot(ns: string, v: number, dropOmega = false): Snapshot {
  const c = String(v);
  const nodes = [
    node(ns, "repo", "repository", "", c),
    node(ns, "alpha", "symbol", `function alpha(){return ${String(v)}}`, c),
    node(ns, "beta", "symbol", `function beta(){return ${String(v)}}`, c),
    ...(dropOmega ? [] : [node(ns, "omega", "symbol", `function omega(){}`, c)]),
  ];
  return {
    nodes,
    edges: [
      {
        type: "calls",
        from: `${ns.slice(5, 9)}-alpha`,
        to: `${ns.slice(5, 9)}-beta`,
        properties: {},
        provenance: [loc(c, "src/alpha.ts", 10 + v)],
        derivation: "inferred",
      },
      ...(dropOmega
        ? []
        : [
            {
              type: "calls",
              from: `${ns.slice(5, 9)}-alpha`,
              to: `${ns.slice(5, 9)}-omega`,
              properties: {},
              provenance: [loc(c, "src/alpha.ts", 20 + v)],
              derivation: "inferred" as const,
            },
          ]),
    ],
  };
}

async function setup() {
  const project = newId(),
    owner = newId(),
    editor = newId(),
    agent = newId(),
    grant = newId();
  for (const u of [owner, editor])
    await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [u, `${u}@example.org`]);
  await w.owner.query("INSERT INTO projects VALUES($1,'Compaction','private',$2)", [
    project,
    owner,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, owner]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, editor]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, owner]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context','graph:contribute'],NULL)",
    [grant, agent, project, owner],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const api = new ContextApi(
    `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`,
    project,
    pat.token,
  );
  const close = async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve) =>
      server.close(() => {
        resolve();
      }),
    );
  };
  return { project, owner, editor, pat, api, close };
}

/** Everything compaction must leave alone, as plain data. */
async function retained(project: string) {
  const q = async (sql: string) => (await w.owner.query(sql, [project])).rows as unknown[];
  return {
    nodeHeads: await q(
      `SELECT n.id, n.revision, n.type, n.title, n.body, n.namespace, n.client_key, n.lifecycle, n.status,
        n.properties, n.graph_revision, n.contribution_id,
        (SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_node_provenance p
          WHERE p.project_id = n.project_id AND p.id = n.id AND p.revision = n.revision) AS prov
       FROM graph_node_heads h JOIN graph_nodes n USING (project_id, id, revision)
       WHERE h.project_id = $1 ORDER BY n.id`,
    ),
    edgeHeads: await q(
      `SELECT e.id, e.revision, e.type, e.from_id, e.to_id, e.lifecycle, e.properties, e.derivation,
        (SELECT jsonb_agg(p.locator ORDER BY p.ordinal) FROM graph_edge_provenance p
          WHERE p.project_id = e.project_id AND p.id = e.id AND p.revision = e.revision) AS prov
       FROM graph_edge_heads h JOIN graph_edges e USING (project_id, id, revision)
       WHERE h.project_id = $1 ORDER BY e.id`,
    ),
    identities: await q(
      "SELECT id, namespace, client_key FROM graph_identities WHERE project_id = $1 ORDER BY 1,2,3",
    ),
    contributions: await q(
      "SELECT id, actor_id, digest, receipt, graph_revision FROM graph_contributions WHERE project_id = $1 ORDER BY id",
    ),
    sequence: await q("SELECT revision::text FROM graph_sequences WHERE project_id = $1"),
    knowledge: await q(
      `SELECT n.id, n.revision, n.title, n.body FROM graph_nodes n
       WHERE n.project_id = $1 AND n.namespace NOT LIKE 'code:%' ORDER BY n.id, n.revision`,
    ),
    legacy: await q(
      `SELECT n.id, n.revision FROM graph_nodes n
       WHERE n.project_id = $1 AND n.namespace = 'code:legacy' ORDER BY n.id, n.revision`,
    ),
  };
}
const rows = async (project: string) => ({
  nodes: await count("graph_nodes", project),
  edges: await count("graph_edges", project),
  nodeProv: await count("graph_node_provenance", project),
  edgeProv: await count("graph_edge_provenance", project),
});

it("compacts only eligible importer-owned history and keeps every current read identical", async () => {
  const { project, owner, editor, pat, api, close } = await setup();
  try {
    // Two code namespaces with several syncs, one omitted symbol (superseded head).
    for (let v = 1; v <= 4; v++) await reconcile(api, snapshot(NS, v), NS);
    await reconcile(api, snapshot(NS, 5, true), NS);
    for (let v = 1; v <= 3; v++) await reconcile(api, snapshot(NS2, v), NS2);
    // Ambiguous ownership: not a code-sync namespace shape and no repository head. Stays.
    for (let v = 1; v <= 3; v++)
      await reconcile(
        api,
        {
          nodes: [
            node(
              "code:legacy",
              "legacy",
              "symbol",
              `function legacy(){return ${String(v)}}`,
              String(v),
            ),
          ],
          edges: [],
        },
        "code:legacy",
      );
    // Knowledge history: a claim revised twice, written by the same agent.
    const access = new AccessService(w.runtimePool);
    const service = new ContributionService(w.runtimePool, access);
    const principal = await access.authenticate(`Bearer ${pat.token}`);
    const claimContribution = {
      contributionId: newId(),
      nodes: [
        {
          type: "claim",
          title: "Retained claim",
          provenance: [{ kind: "url" as const, ref: "https://example.org/claim" }],
        },
      ],
    };
    const created = await service.submitContribution(principal, project, claimContribution);
    expect(created.status).toBe("applied");
    const claimId = created.nodeIds[0] as string;
    for (const n of [1, 2])
      expect(
        (
          await service.submitContribution(principal, project, {
            contributionId: newId(),
            revisions: [
              {
                nodeId: claimId,
                expectedRevision: n,
                body: `claim body ${String(n)}`,
                provenance: [{ kind: "url" as const, ref: "https://example.org/claim" }],
              },
            ],
          })
        ).status,
      ).toBe("applied");

    const before = await retained(project);
    const rowsBefore = await rows(project);
    const currentBefore = await api.all({ include_inactive: "true" });

    // Dry run: report (plain read-only SELECTs) and function agree.
    const client = await w.owner.connect();
    let report;
    try {
      await client.query("BEGIN READ ONLY");
      report = await dryRunReport(client, [project]);
      await client.query("ROLLBACK");
    } finally {
      client.release();
    }
    const dry = await compact(owner, project, true);
    expect(await rows(project)).toEqual(rowsBefore);
    const totals = report.projects[0]?.totals;
    expect(dry.nodeRevisions).toBeGreaterThan(0);
    expect(dry.edgeRevisions).toBeGreaterThan(0);
    expect(totals).toMatchObject({
      nodeRevisions: dry.nodeRevisions,
      nodeProvenance: dry.nodeProvenance,
      edgeRevisions: dry.edgeRevisions,
      edgeProvenance: dry.edgeProvenance,
    });
    expect(report.dependencyChecks).toEqual({
      candidate_selected_by_head: 0,
      candidate_contribution_missing: 0,
      candidate_logical_head_missing: 0,
      candidate_identity_missing: 0,
      head_revision_row_missing: 0,
    });
    const ambiguities = report.projects[0]?.ownershipAmbiguities.nodes ?? [];
    expect(ambiguities).toContainEqual({ reason: "namespace_not_code_sync", revisions: 2 });

    // Authorization: only the project owner.
    await expect(
      w.owner.query("SELECT cboard_compact_code_history($1::uuid,$2::uuid,false)", [
        editor,
        project,
      ]),
    ).rejects.toMatchObject({ code: "CB403" });
    await expect(
      w.owner.query("SELECT cboard_compact_code_history($1::uuid,$2::uuid,false)", [
        newId(),
        project,
      ]),
    ).rejects.toMatchObject({ code: "CB403" });
    await expect(
      w.runtimePool.query("SELECT cboard_compact_code_history($1::uuid,$2::uuid,true)", [
        owner,
        project,
      ]),
    ).rejects.toMatchObject({ code: "42501" });
    // The guard still holds for everyone else: no direct deletes of graph rows.
    await expect(
      w.runtimePool.query("DELETE FROM graph_nodes WHERE project_id=$1", [project]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.owner.query(
        `DELETE FROM graph_nodes n USING graph_node_heads h WHERE n.project_id=$1
         AND h.project_id=n.project_id AND h.id=n.id AND h.revision<>n.revision`,
        [project],
      ),
    ).rejects.toMatchObject({ code: "23000" });
    expect(await rows(project)).toEqual(rowsBefore);

    // Execute.
    const executed = await compact(owner, project, false);
    for (const key of ["nodeRevisions", "nodeProvenance", "edgeRevisions", "edgeProvenance"])
      expect(executed[key]).toBe(dry[key]);
    const after = await rows(project);
    expect(rowsBefore.nodes - after.nodes).toBe(dry.nodeRevisions);
    expect(rowsBefore.edges - after.edges).toBe(dry.edgeRevisions);
    expect(rowsBefore.nodeProv - after.nodeProv).toBe(dry.nodeProvenance);
    expect(rowsBefore.edgeProv - after.edgeProv).toBe(dry.edgeProvenance);

    // Heads, identities, contributions (digests and receipts), knowledge and ambiguous rows stay.
    expect(await retained(project)).toEqual(before);
    expect(await api.all({ include_inactive: "true" })).toEqual(currentBefore);

    // Retention boundary and audit receipts.
    const boundary = async () =>
      (
        await w.owner.query<{ b: string; n: string }>(
          "SELECT boundary_revision AS b, node_revisions_removed AS n FROM graph_code_retention WHERE project_id=$1",
          [project],
        )
      ).rows[0];
    const retention = await boundary();
    expect(Number(retention?.b)).toBeGreaterThan(0);
    expect(Number(retention?.n)).toBe(dry.nodeRevisions);
    const receipts = (
      await w.owner.query(
        "SELECT dry_run, rule_version FROM graph_code_compactions WHERE project_id=$1 ORDER BY at, id",
        [project],
      )
    ).rows;
    expect(receipts).toEqual([
      { dry_run: true, rule_version: 1 },
      { dry_run: false, rule_version: 1 },
    ]);

    // Replay of a prior contribution returns the identical stored receipt.
    const replay = await service.submitContribution(principal, project, claimContribution);
    expect(replay).toEqual(created);

    // Idempotent: a second run removes nothing and leaves the boundary alone.
    const again = await compact(owner, project, false);
    expect(again).toMatchObject({ nodeRevisions: 0, edgeRevisions: 0, nodeProvenance: 0 });
    expect(await rows(project)).toEqual(after);
    expect((await boundary())?.b).toBe(retention?.b);

    // A later sync still works, including reviving the superseded identity.
    const inactive = (await api.all({ namespace: NS, include_inactive: "true" })).nodes.find(
      (n) => n.clientKey === "aaaa-omega",
    );
    expect(inactive?.lifecycle).toBe("superseded");
    const sync = await reconcile(api, snapshot(NS, 6), NS);
    expect(sync.contributions).toBeGreaterThan(0);
    const revived = (await api.all({ namespace: NS, include_inactive: "true" })).nodes.find(
      (n) => n.clientKey === "aaaa-omega",
    );
    expect(revived).toMatchObject({ id: inactive?.id, lifecycle: "active" });
    expect((await reconcile(api, snapshot(NS, 6), NS)).contributions).toBe(0);
    // And the new history compacts on the next run.
    const next = await compact(owner, project, false);
    expect(next.nodeRevisions).toBeGreaterThan(0);
  } finally {
    await close();
  }
});

it("reports a retention gap on historical reads that could include removed code history", async () => {
  const { project, owner, pat, api, close } = await setup();
  try {
    const access = new AccessService(w.runtimePool);
    const reader = new GraphReader(w.runtimePool, access);
    const member = await access.authenticate(`Bearer ${pat.token}`);
    for (let v = 1; v <= 4; v++) await reconcile(api, snapshot(NS, v), NS);

    // Nothing compacted yet: full history, no gap.
    expect(await reader.changedSince(member, project, 0)).not.toHaveProperty("retentionGap");

    const currentBefore = await api.all({ include_inactive: "true" });
    const dry = await compact(owner, project, true);
    expect(dry.nodeRevisions).toBeGreaterThan(0);
    // A dry run records no boundary.
    expect(await reader.changedSince(member, project, 0)).not.toHaveProperty("retentionGap");

    await compact(owner, project, false);
    const boundary = Number(
      (
        await w.owner.query<{ b: string }>(
          "SELECT boundary_revision AS b FROM graph_code_retention WHERE project_id=$1",
          [project],
        )
      ).rows[0]?.b,
    );
    expect(boundary).toBeGreaterThan(0);

    // Below the boundary the success result says history is missing and how to recover.
    const gap = { boundaryRevision: boundary, recover: "full_read" };
    const below = await reader.changedSince(member, project, 0);
    expect(below.retentionGap).toEqual(gap);
    expect(below.changes.length).toBeGreaterThan(0);
    expect((await reader.changedSince(member, project, boundary - 1)).retentionGap).toEqual(gap);
    // Every page of a scan carries it.
    const first = await reader.changedSince(member, project, 0, 1);
    expect(first.nextCursor).toBeDefined();
    expect(
      (await reader.changedSince(member, project, 0, 1, first.nextCursor)).retentionGap,
    ).toEqual(gap);
    // Narrowing the layers does not hide it: code changes are still enumerated.
    expect(
      (await reader.changedSince(member, project, 0, 100, undefined, ["knowledge"])).retentionGap,
    ).toEqual(gap);

    // At or above the boundary the scan is complete: normal result.
    const at = await reader.changedSince(member, project, boundary);
    expect(at).not.toHaveProperty("retentionGap");
    expect(at.head).toBe(at.revision);

    // Readers without code access never see code history, so there is no gap for them.
    await w.owner.query("UPDATE projects SET visibility='public' WHERE id=$1", [project]);
    const anon = await reader.changedSince({ kind: "anonymous" }, project, 0);
    expect(anon).not.toHaveProperty("retentionGap");
    expect(anon.changes).toEqual([]);

    // Head reads are untouched.
    expect(await api.all({ include_inactive: "true" })).toEqual(currentBefore);

    // A later sync moves the head past the boundary: scans from there are complete again.
    await reconcile(api, snapshot(NS, 5), NS);
    const later = await reader.changedSince(member, project, boundary);
    expect(later).not.toHaveProperty("retentionGap");
    expect(later.changes.length).toBeGreaterThan(0);
  } finally {
    await close();
  }
});
