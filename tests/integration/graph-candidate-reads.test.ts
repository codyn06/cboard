import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { AccessService } from "@cboard/access";
import { GraphReader, type GraphPrincipal } from "../../packages/graph/src/read.js";
import { createNodePublic, markVisibleNodesPublic, setupUrls } from "./harness.js";

const schema = "graph_candidates_" + randomUUID().replaceAll("-", "");
const project = randomUUID(),
  human = randomUUID(),
  actor = randomUUID();
const node = (i: number) => `019a6000-0000-7000-8001-${i.toString(16).padStart(12, "0")}`;
const edge = (i: number) => `019a6000-0000-7000-8002-${i.toString(16).padStart(12, "0")}`;
const member = { kind: "human", id: human } as const;
const visitor = { kind: "anonymous" } as const;
const docs = ["documents"];
const activityProject = randomUUID();
const activityNodes = Array.from({ length: 1500 }, (_, i) => node(10000 + i));
const activityEdges = Array.from({ length: 2000 }, (_, i) => edge(10000 + i));
let owner: pg.Pool, runtime: pg.Pool, reader: GraphReader;

beforeAll(async () => {
  const urls = setupUrls();
  owner = new pg.Pool({ connectionString: urls.owner, max: 1 });
  await owner.query(`CREATE SCHEMA ${schema}`);
  await owner.query(`SET search_path TO ${schema}, public`);
  await owner.query(`GRANT USAGE ON SCHEMA ${schema} TO cboard_runtime`);
  await owner.query(
    "CREATE TABLE projects(id uuid PRIMARY KEY,title text NOT NULL,visibility text NOT NULL,owner_id uuid NOT NULL)",
  );
  await owner.query("GRANT SELECT ON projects TO cboard_runtime");
  await createNodePublic(owner);
  for (const migration of ["006_typed_graph.sql", "014_document_pages.sql"]) {
    await owner.query(
      await readFile(
        new URL(`../../packages/postgres/migrations/${migration}`, import.meta.url),
        "utf8",
      ),
    );
  }
  await owner.query("INSERT INTO projects VALUES($1,'Candidates','public',$2)", [project, human]);
  await owner.query("INSERT INTO graph_sequences VALUES($1,10)", [project]);
  const c = await owner.connect();
  try {
    await c.query("BEGIN");
    const contributions = [
      "bulk",
      "public",
      "repo",
      "context",
      "hidden-page",
      "page",
      "repo-edge",
      "inactive",
      "empty-own",
    ];
    for (const [i, id] of contributions.entries()) {
      await c.query(
        `INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision,created_at)
        VALUES($1,$2,$3,'fixture','{"status":"applied"}',10,
          CASE WHEN $2='page' THEN '2026-02-01 00:00:00.000999+00'::timestamptz
          ELSE '2026-01-01'::timestamptz + $4 * interval '1 day' END)`,
        [project, id, id === "empty-own" ? human : actor, i],
      );
    }
    // More than one batch of invisible contributions must not hide older visible activity.
    await c.query(
      `INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision,created_at)
      SELECT $1,'zz-empty-' || i,$2,'fixture','{"status":"conflict"}',10,'2026-02-01 00:00:00.000999+00'::timestamptz
      FROM generate_series(1,105) i`,
      [project, actor],
    );
    const ids = Array.from({ length: 2009 }, (_, i) => node(i));
    await c.query("INSERT INTO graph_node_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      project,
      ids,
    ]);
    await c.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision,reason)
      SELECT $1,id,1,CASE WHEN i=3 THEN 'file' WHEN i IN (4,5) THEN 'document_page' ELSE 'requirement' END,
      'Node ' || i, CASE WHEN i=4 THEN $4 WHEN i=5 THEN $5 ELSE '' END,'{}','default','{}','extracted',
      CASE WHEN i=6 THEN 'withdrawn' ELSE 'active' END,$2,
      CASE i WHEN 2 THEN 'repo' WHEN 3 THEN 'context' WHEN 4 THEN 'hidden-page' WHEN 5 THEN 'page' WHEN 6 THEN 'inactive'
        ELSE CASE WHEN i>8 THEN 'bulk' ELSE 'public' END END,
      CASE WHEN i IN (0,7) OR i>8 THEN 1 ELSE 10 END, CASE WHEN i=6 THEN 'Fixture withdrawal' ELSE NULL END
      FROM unnest($3::uuid[]) WITH ORDINALITY t(id,ordinal) CROSS JOIN LATERAL (SELECT ordinal-1 AS i) x`,
      [project, actor, ids, `[[cite:${node(2)}]]`, `[[cite:${node(1)}]]`],
    );
    await c.query('INSERT INTO graph_node_provenance VALUES($1,$2,1,0,\'{"kind":"repo"}\')', [
      project,
      node(2),
    ]);
    // A changed edge has an old endpoint, which must still be available to visibility joins.
    const targets = [1, 2, 3, 4, 5, 6, 8, 7];
    for (const [i, target] of targets.entries()) {
      await c.query("INSERT INTO graph_edge_heads VALUES($1,$2,1)", [project, edge(i + 1)]);
      await c.query(
        `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
        VALUES($1,$2,1,'supports',$3,$4,'{}','extracted','active',$5,$6,$7)`,
        [
          project,
          edge(i + 1),
          node(i === 7 ? 9 : 0),
          node(target),
          actor,
          i === 6 ? "repo-edge" : "public",
          i === 7 ? 8 : 10,
        ],
      );
    }
    await c.query('INSERT INTO graph_edge_provenance VALUES($1,$2,1,0,\'{"kind":"repo"}\')', [
      project,
      edge(7),
    ]);
    await c.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
      VALUES($1,$2,2,'supports',$3,$4,'{}','extracted','active',$5,'public',10)`,
      [project, edge(8), node(0), node(7), actor],
    );
    await c.query("UPDATE graph_edge_heads SET revision=2 WHERE project_id=$1 AND id=$2", [
      project,
      edge(8),
    ]);
    await c.query("INSERT INTO projects VALUES($1,'Large activity','public',$2)", [
      activityProject,
      human,
    ]);
    await c.query("INSERT INTO graph_sequences VALUES($1,10)", [activityProject]);
    await c.query(
      `INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision,created_at)
      VALUES($1,'large-sync',$2,'fixture','{"status":"applied"}',10,'2026-03-01 00:00:00+00')`,
      [activityProject, actor],
    );
    await c.query("INSERT INTO graph_node_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      activityProject,
      activityNodes,
    ]);
    await c.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision,reason)
      SELECT $1,id,1,CASE WHEN i=2 THEN 'file' WHEN i IN (3,4) THEN 'document_page' ELSE 'requirement' END,
      'Activity node ' || i, CASE WHEN i=3 THEN $4 WHEN i=4 THEN $5 ELSE '' END,
      '{}','default','{}','extracted',CASE WHEN i=5 THEN 'withdrawn' ELSE 'active' END,
      $2,'large-sync',10,CASE WHEN i=5 THEN 'Fixture withdrawal' ELSE NULL END
      FROM unnest($3::uuid[]) WITH ORDINALITY t(id,ordinal) CROSS JOIN LATERAL (SELECT ordinal-1 AS i) x`,
      [activityProject, actor, activityNodes, `[[cite:${node(10000)}]]`, `[[cite:${node(10001)}]]`],
    );
    await c.query(
      `INSERT INTO graph_node_provenance SELECT $1,id,1,0,
      CASE WHEN id=$3::uuid THEN '{"kind":"repo"}'::jsonb ELSE '{"kind":"url","ref":"https://example.org"}'::jsonb END
      FROM unnest($2::uuid[]) id`,
      [activityProject, activityNodes, node(10001)],
    );
    await c.query("INSERT INTO graph_edge_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      activityProject,
      activityEdges,
    ]);
    await c.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision,reason)
      SELECT $1,id,1,'supports',$4,($5::uuid[])[(i % 1500 + 1)::integer],'{}','extracted',
      CASE WHEN i=8 THEN 'withdrawn' ELSE 'active' END,$2,'large-sync',10,
      CASE WHEN i=8 THEN 'Fixture withdrawal' ELSE NULL END
      FROM unnest($3::uuid[]) WITH ORDINALITY t(id,ordinal) CROSS JOIN LATERAL (SELECT ordinal-1 AS i) x`,
      [activityProject, actor, activityEdges, node(10000), activityNodes],
    );
    await c.query(
      `INSERT INTO graph_edge_provenance SELECT $1,id,1,0,'{"kind":"repo"}'::jsonb FROM unnest($2::uuid[]) id`,
      [activityProject, [edge(10007), edge(11507)]],
    );
    await c.query("COMMIT");
    await markVisibleNodesPublic(c);
  } catch (error) {
    await c.query("ROLLBACK");
    throw error;
  } finally {
    c.release();
  }
  runtime = new pg.Pool({
    connectionString: urls.runtime,
    options: `-c search_path=${schema},public`,
  });
  const access = {
    authorize: (p: GraphPrincipal) => Promise.resolve({ readContext: p.kind === "human" }),
  } as unknown as AccessService;
  reader = new GraphReader(runtime, access);
});

afterAll(async () => {
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- setup can fail before assignment.
  await runtime?.end();
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- setup can fail before assignment.
  if (owner) {
    await owner.query(`DROP SCHEMA IF EXISTS ${schema} CASCADE`);
    await owner.end();
  }
});

describe("candidate graph reads (#168)", () => {
  for (const [label, principal, expectedEdges, hidden] of [
    ["member", member, [1, 2, 3, 4, 5, 7, 8], []],
    ["visitor", visitor, [1, 5, 8], [2, 3, 4]],
  ] as const) {
    it(`${label}: getNode preserves visibility, edge cursor and inactive rules`, async () => {
      const result = await reader.getNode(principal, project, node(0));
      expect(result.edges.map((e) => e.id)).toEqual(expectedEdges.map(edge));
      expect(result.truncated).toBe(false);
      expect(
        (await reader.getNode(principal, project, node(0), edge(3))).edges.map((e) => e.id),
      ).toEqual(expectedEdges.filter((i) => i > 3).map(edge));
      for (const i of hidden)
        await expect(reader.getNode(principal, project, node(i))).rejects.toMatchObject({
          status: 404,
        });
      expect((await reader.getNode(principal, project, node(5))).node.id).toBe(node(5));
      await expect(reader.getNode(principal, project, node(6))).rejects.toMatchObject({
        status: 404,
      });
      if (label === "member") {
        expect(
          (await reader.getNode(principal, project, node(6), undefined, true)).node.lifecycle,
        ).toBe("withdrawn");
        expect(
          (await reader.getNode(principal, project, node(0), undefined, true)).edges.map(
            (e) => e.id,
          ),
        ).toContain(edge(6));
      } else
        await expect(
          reader.getNode(principal, project, node(6), undefined, true),
        ).rejects.toMatchObject({ status: 403 });
    });

    it(`${label}: paths retain visible endpoints and hide inaccessible starts`, async () => {
      expect((await reader.paths(principal, project, node(0), node(7))).path).toEqual([
        node(0),
        node(7),
      ]);
      expect((await reader.paths(principal, project, node(0), node(5))).path).toEqual([
        node(0),
        node(5),
      ]);
      for (const i of label === "member" ? [1, 2, 3, 4, 8] : [1]) {
        expect((await reader.paths(principal, project, node(0), node(i))).path).toEqual([
          node(0),
          node(i),
        ]);
      }
      if (label === "visitor")
        expect((await reader.paths(principal, project, node(0), node(8))).path).toEqual([]);
      for (const i of hidden)
        await expect(reader.paths(principal, project, node(0), node(i))).rejects.toMatchObject({
          status: 404,
        });
      await expect(reader.paths(principal, project, node(0), node(6))).rejects.toMatchObject({
        status: 404,
      });
    });

    it(`${label}: changedSince preserves cursor paging, inactive changes and document opt-in`, async () => {
      const changes: string[] = [];
      let cursor: string | undefined;
      do {
        const page = await reader.changedSince(principal, project, 9, 2, cursor, docs);
        expect(page.head).toBe(10);
        changes.push(...page.changes.map((c) => `${c.kind}:${c.id}`));
        cursor = page.nextCursor;
      } while (cursor);
      const expectedNodes = label === "member" ? [1, 2, 3, 4, 5, 6, 8] : [1, 5, 6, 8];
      const changedEdges = label === "member" ? [1, 2, 3, 4, 5, 6, 7, 8] : [1, 5, 6, 8];
      expect(changes).toEqual([
        ...changedEdges.map((i) => `edge:${edge(i)}`),
        ...expectedNodes.map((i) => `node:${node(i)}`),
      ]);
      const withoutDocs = await reader.changedSince(principal, project, 9, 100);
      expect(withoutDocs.changes.filter((c) => c.kind === "node").map((c) => c.id)).not.toContain(
        node(5),
      );
      expect(withoutDocs.changes.filter((c) => c.kind === "edge").map((c) => c.id)).not.toContain(
        edge(5),
      );
      await expect(reader.changedSince(principal, project, 9, 2, "9:2")).rejects.toMatchObject({
        status: 409,
      });
      expect(
        (await reader.changedSince(principal, project, 7, 100, undefined, docs)).changes
          .filter((c) => c.id === edge(8))
          .map((c) => [c.revision, c.graphRevision]),
      ).toEqual([
        [1, 8],
        [2, 10],
      ]);
    });

    it(`${label}: activity scans past invisible batches and preserves own contributions`, async () => {
      const result = await reader.activity(principal, project, 10, docs);
      expect(result.items.map((i) => i.contributionId)).toEqual(
        label === "member"
          ? ["page", "empty-own", "repo-edge", "hidden-page", "context", "repo", "public", "bulk"]
          : ["page", "public", "bulk"],
      );
      const publicItem = result.items.find((i) => i.contributionId === "public");
      expect(publicItem?.truncated).toBe(false);
      expect(publicItem?.visibleChanges).toBe(4 + expectedEdges.filter((i) => i !== 7).length);
      expect(publicItem?.nodeIds.slice().sort()).toEqual([0, 1, 7, 8].map(node));
      expect(publicItem?.edgeIds.slice().sort()).toEqual(
        expectedEdges.filter((i) => i !== 7).map(edge),
      );
      expect((await reader.activity(principal, project, 1, docs)).items[0]?.contributionId).toBe(
        "page",
      );
      expect(
        (await reader.activity(principal, project, 10)).items.map((i) => i.contributionId),
      ).not.toContain("page");
    });

    it(`${label}: activity caps ids from the first 26 candidates of a large code-sync contribution`, async () => {
      for (const layers of [undefined, docs]) {
        const hiddenNodes = label === "member" ? [5] : [1, 2, 4, 5];
        if (!layers) hiddenNodes.push(3, 4);
        const sampledNodes = activityNodes.slice(0, 26).filter((_, i) => !hiddenNodes.includes(i));
        const expectedNodes = sampledNodes.slice(0, 25);
        const sampledEdges = activityEdges
          .slice(0, 26)
          .filter(
            (_, i) =>
              !hiddenNodes.includes(i % 1500) &&
              i !== 8 &&
              (label === "member" || ![7, 1507].includes(i)),
          );
        const expectedEdges = sampledEdges.slice(0, 25);
        const result = await reader.activity(principal, activityProject, 1, layers);
        expect(result.revision).toBe(10);
        expect(result.items).toHaveLength(1);
        expect(result.items[0]).toMatchObject({
          contributionId: "large-sync",
          // Only visible sampled rows count, so hidden rows never set the flag.
          truncated: sampledNodes.length > 25 || sampledEdges.length > 25,
          revision: 10,
          status: "applied",
          visibleChanges: expectedNodes.length + expectedEdges.length,
          createdAt: "2026-03-01T00:00:00.000Z",
          summary: "Structurally checked/applied graph contribution",
        });
        expect(result.items[0]?.nodeIds.slice().sort()).toEqual(expectedNodes);
        expect(result.items[0]?.edgeIds.slice().sort()).toEqual(expectedEdges);
      }
    });

    it(`${label}: activity bounds visible node and edge CTEs for large contributions`, async () => {
      const plans = await explainRead(
        () => reader.activity(principal, activityProject, 1, docs),
        (sql) => sql.includes("nc AS"),
      );
      for (const name of ["n", "e"]) {
        const materialized = plans.find((plan) => plan["Subplan Name"] === `CTE ${name}`);
        expect(materialized).toBeDefined();
        expect(materialized?.["Actual Rows"]).toBeGreaterThan(0);
        expect(materialized?.["Actual Rows"]).toBeLessThanOrEqual(20 * 26 * 3);
        for (const scan of plans.filter((plan) => plan["CTE Name"] === name))
          expect(scan["Actual Rows"]).toBeLessThanOrEqual(20 * 26 * 3);
      }
    });

    it(`${label}: viewPage and queryEdges keep visibility and cursors`, async () => {
      const page = await reader.viewPage(principal, project, ["document_page"]);
      expect(page.nodes.map((n) => n.id)).toEqual((label === "member" ? [5, 4] : [5]).map(node));
      expect(
        (await reader.viewPage(principal, project, ["document_page"], node(5))).nodes.map(
          (n) => n.id,
        ),
      ).toEqual((label === "member" ? [4] : []).map(node));
      if (label === "visitor")
        expect(
          (await reader.viewPage(principal, project, ["document_page"], node(4))).nodes,
        ).toEqual([]);
      expect(
        (
          await reader.queryEdges(principal, project, undefined, undefined, 100, false, 9, docs)
        ).edges.map((e) => e.id),
      ).toEqual(expectedEdges.map(edge));
      expect(
        (
          await reader.queryEdges(principal, project, undefined, edge(3), 100, false, 9, docs)
        ).edges.map((e) => e.id),
      ).toEqual(expectedEdges.filter((i) => i > 3).map(edge));
    });

    it(`${label}: queryGraph candidates preserve layer, id and delta filters`, async () => {
      expect(
        (
          await reader.queryGraph(principal, project, {
            nodeId: node(0),
            incidentEdges: true,
            layers: ["planning", "documents"],
          })
        ).edges.map((e) => e.id),
      ).toEqual(expectedEdges.map(edge));
      expect((await reader.queryGraph(principal, project, { nodeId: node(5) })).nodes).toEqual([]);
      expect(
        (
          await reader.queryGraph(principal, project, { nodeId: node(5), layers: docs, since: 9 })
        ).nodes.map((n) => n.id),
      ).toEqual([node(5)]);
      for (const i of hidden)
        expect(
          (await reader.queryGraph(principal, project, { nodeId: node(i), layers: docs })).nodes,
        ).toEqual([]);
    });
  }

  it("getNode edge read materializes only candidate nodes among 2,000 unrelated heads", async () => {
    await expectCandidateBound(
      () => reader.getNode(member, project, node(0)),
      (sql) => sql.includes("SELECT * FROM e"),
      8,
    );
  });
  it("changedSince materializes only changed heads and their endpoints among 2,000 unrelated heads", async () => {
    await expectCandidateBound(
      () => reader.changedSince(member, project, 9),
      (sql) => sql.includes("UNION ALL SELECT 'edge'"),
      7,
    );
  });
});

type Plan = {
  "Node Type": string;
  "CTE Name"?: string;
  "Relation Name"?: string;
  "Parent Relationship"?: string;
  "Subplan Name"?: string;
  "Actual Rows": number;
  Plans?: Plan[];
};
async function expectCandidateBound(
  run: () => Promise<unknown>,
  matches: (sql: string) => boolean,
  maximum: number,
) {
  const plans = await explainRead(run, matches);
  const materialized = plans.find((plan) => plan["Subplan Name"] === "CTE n");
  expect(materialized).toBeDefined();
  expect(materialized?.["Actual Rows"]).toBeGreaterThan(0);
  expect(materialized?.["Actual Rows"]).toBeLessThanOrEqual(maximum);
  const scans = plans.filter((plan) => plan["CTE Name"] === "n");
  expect(scans.length).toBeGreaterThan(0);
  for (const scan of scans) expect(scan["Actual Rows"]).toBeLessThanOrEqual(maximum);
}
function flattenPlan(plan: Plan): Plan[] {
  return [plan, ...(plan.Plans ?? []).flatMap(flattenPlan)];
}
async function explainRead(run: () => Promise<unknown>, matches: (sql: string) => boolean) {
  // Observe the SQL actually executed by the reader; no duplicate test-only query builder.
  const spy = vi.spyOn(pg.Client.prototype, "query");
  let calls: unknown[][];
  try {
    await run();
    calls = spy.mock.calls;
  } finally {
    spy.mockRestore();
  }
  const call = calls.find((args) => typeof args[0] === "string" && matches(args[0]));
  expect(call).toBeDefined();
  const result = await owner.query<{ "QUERY PLAN": { Plan: Plan }[] }>(
    "EXPLAIN (ANALYZE, FORMAT JSON) " + String(call?.[0]),
    call?.[1] as unknown[],
  );
  const plan = result.rows[0]?.["QUERY PLAN"][0]?.Plan;
  if (!plan) throw new Error("EXPLAIN did not return a plan");
  return flattenPlan(plan);
}
