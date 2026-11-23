import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { AccessService } from "@cboard/access";
import { GraphReader, type GraphPrincipal } from "../../packages/graph/src/read.js";
import { createNodePublic, markNodesPublic, setupUrls } from "./harness.js";

// #228: query_graph_edges timed out on hosted because visibility was computed for every edge in the
// project before LIMIT. Edge heads are paged first now; these tests pin the paging and the gate.
const schema = "graph_edge_paging_" + randomUUID().replaceAll("-", "");
const project = randomUUID(),
  human = randomUUID(),
  actor = randomUUID();
const hex = (i: number) => i.toString(16).padStart(12, "0");
const node = (i: number) => `019a6000-0000-7000-8001-${hex(i)}`;
const edge = (i: number) => `019a6000-0000-7000-8002-${hex(i)}`;
const NODES = 4000,
  EDGES = 8000,
  HIDDEN_RUN = 3500, // more private-endpoint edges than one read scans (10 pages of 300)
  TAIL = 5;
const privateNode = (i: number) => i % 10 === 0;
const repoNode = (i: number) => i % 10 === 5;
const hiddenRun = (i: number) => 20000 + i;
const tail = (i: number) => 30000 + i;
// [edge id number, from, to, inactive, repo provenance, namespace]
const specs: [number, number, number, boolean, boolean, boolean][] = [];
for (let i = 0; i < EDGES; i++)
  specs.push([i, i % NODES, (i * 7 + 1) % NODES, i % 101 === 3, i % 97 === 0, i % 2 === 0]);
for (let i = 0; i < HIDDEN_RUN; i++) specs.push([hiddenRun(i), 0, 1, false, false, false]);
for (let i = 0; i < TAIL; i++) specs.push([tail(i), 1, 2, false, false, true]);
const expected = (visitor: boolean, namespace = false) =>
  specs
    .filter(
      ([, from, to, inactive, repo, ns]) =>
        !inactive &&
        (!namespace || ns) &&
        (!visitor || (!repo && ![from, to].some((n) => privateNode(n) || repoNode(n)))),
    )
    .map(([i]) => edge(i))
    .sort();
const bigProject = randomUUID();
const member = { kind: "human", id: human } as const;
const visitor = { kind: "anonymous" } as const;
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
  await owner.query("INSERT INTO projects VALUES($1,'Edge paging','public',$2)", [project, human]);
  await owner.query("INSERT INTO graph_sequences VALUES($1,10)", [project]);
  const c = await owner.connect();
  try {
    await c.query("BEGIN");
    await c.query(
      `INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision)
      VALUES($1,'seed',$2,'fixture','{"status":"applied"}',10)`,
      [project, actor],
    );
    const nodes = Array.from({ length: NODES }, (_, i) => node(i));
    await c.query("INSERT INTO graph_node_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      project,
      nodes,
    ]);
    await c.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
      SELECT $1,id,1,'requirement','Node ' || (ordinal-1),'','{}','default','{}','extracted','active',$2,'seed',10
      FROM unnest($3::uuid[]) WITH ORDINALITY t(id,ordinal)`,
      [project, actor, nodes],
    );
    // Three provenance rows per node, as on hosted, where the aggregate made every node costly.
    await c.query(
      `INSERT INTO graph_node_provenance SELECT $1,id,1,k,
      CASE WHEN k=0 AND (ordinal-1)%10=5 THEN '{"kind":"repo"}'::jsonb ELSE '{"kind":"url","ref":"https://example.org"}'::jsonb END
      FROM unnest($2::uuid[]) WITH ORDINALITY t(id,ordinal), generate_series(0,2) k`,
      [project, nodes],
    );
    await markNodesPublic(
      c,
      project,
      nodes.filter((_, i) => !privateNode(i) && !repoNode(i)),
    );
    const ids = specs.map(([i]) => edge(i));
    await c.query("INSERT INTO graph_edge_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      project,
      ids,
    ]);
    await c.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision,reason)
      SELECT $1,e.id,1,'supports',f.id,t.id,CASE WHEN s.ns THEN '{"contextNamespace":"ns"}'::jsonb ELSE '{}'::jsonb END,
      'extracted',CASE WHEN s.inactive THEN 'withdrawn' ELSE 'active' END,$2,'seed',
      CASE WHEN s.n % 3 = 0 THEN 9 ELSE 10 END, CASE WHEN s.inactive THEN 'Fixture withdrawal' END
      FROM unnest($3::uuid[], $4::int[], $5::int[], $6::int[], $7::boolean[], $8::boolean[]) s(id,n,f,t,inactive,ns)
      CROSS JOIN LATERAL (SELECT s.id AS id) e
      JOIN LATERAL (SELECT ($9::uuid[])[s.f+1] AS id) f ON true
      JOIN LATERAL (SELECT ($9::uuid[])[s.t+1] AS id) t ON true`,
      [
        project,
        actor,
        ids,
        specs.map(([i]) => i),
        specs.map(([, f]) => f),
        specs.map(([, , t]) => t),
        specs.map(([, , , x]) => x),
        specs.map(([, , , , , ns]) => ns),
        nodes,
      ],
    );
    await c.query(
      `INSERT INTO graph_edge_provenance SELECT $1,id,1,0,'{"kind":"repo"}'::jsonb FROM unnest($2::uuid[]) id`,
      [project, specs.filter((s) => s[4]).map(([i]) => edge(i))],
    );
    // A second project holds one edge larger than the read budget.
    await c.query("INSERT INTO projects VALUES($1,'Big edge','public',$2)", [bigProject, human]);
    await c.query("INSERT INTO graph_sequences VALUES($1,10)", [bigProject]);
    await c.query(
      `INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision)
      VALUES($1,'seed',$2,'fixture','{"status":"applied"}',10)`,
      [bigProject, actor],
    );
    await c.query("INSERT INTO graph_node_heads SELECT $1,id,1 FROM unnest($2::uuid[]) id", [
      bigProject,
      [node(0), node(1)],
    ]);
    await c.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
      SELECT $1,id,1,'requirement','Big ' || id,'','{}','default','{}','extracted','active',$2,'seed',10
      FROM unnest($3::uuid[]) id`,
      [bigProject, actor, [node(0), node(1)]],
    );
    await c.query("INSERT INTO graph_edge_heads VALUES($1,$2,1)", [bigProject, edge(1)]);
    await c.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
      VALUES($1,$2,1,'supports',$3,$4,jsonb_build_object('note',repeat('x',80000)),'extracted','active',$5,'seed',10)`,
      [bigProject, edge(1), node(0), node(1), actor],
    );
    await c.query("COMMIT");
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
}, 120000);

afterAll(async () => {
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- setup can fail before assignment.
  await runtime?.end();
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- setup can fail before assignment.
  if (owner) {
    await owner.query(`DROP SCHEMA IF EXISTS ${schema} CASCADE`);
    await owner.end();
  }
});

async function readAll(
  principal: GraphPrincipal,
  limit: number,
  namespace?: string,
  since?: number,
  inactive = false,
) {
  const ids: string[] = [];
  let cursor: string | undefined,
    pages = 0,
    shortPages = 0;
  do {
    const page = await reader.queryEdges(
      principal,
      project,
      namespace,
      cursor,
      limit,
      inactive,
      since,
    );
    ids.push(...page.edges.map((e) => e.id));
    if (page.truncated && page.edges.length < limit) shortPages++;
    expect(page.truncated).toBe(page.nextCursor !== undefined);
    cursor = page.nextCursor;
    expect(++pages).toBeLessThan(2000);
  } while (cursor);
  return { ids, pages, shortPages };
}

describe("edge reads page heads before visibility (#228)", () => {
  for (const [label, principal, isVisitor] of [
    ["member", member, false],
    ["visitor", visitor, true],
  ] as const) {
    it(`${label}: limit and cursor paging return the full visible set`, async () => {
      const want = expected(isVisitor);
      for (const limit of [50, 300]) {
        const got = await readAll(principal, limit);
        expect(got.ids).toEqual(want);
      }
    });

    it(`${label}: namespace and since filters apply while paging`, async () => {
      expect((await readAll(principal, 50, "ns")).ids).toEqual(expected(isVisitor, true));
      // Edges written after revision 9 are those with n % 3 != 0 (graph_revision 10).
      const since = await reader.queryEdges(
        principal,
        project,
        undefined,
        undefined,
        300,
        false,
        9,
      );
      expect(since.edges.length).toBeGreaterThan(0);
      expect(since.edges.every((e) => e.graphRevision > 9)).toBe(true);
      expect(
        (await readAll(principal, 50, undefined, 9)).ids.every((id) =>
          expected(isVisitor).includes(id),
        ),
      ).toBe(true);
    });
  }

  it("visitor: edges touching private or repo-derived nodes stay hidden", async () => {
    const { ids } = await readAll(visitor, 300);
    const set = new Set(ids);
    // edge 0 starts at private node 0, edge 5 at repo-derived node 5, edge 97 has repo provenance
    for (const i of [0, 5, 97, hiddenRun(0), hiddenRun(HIDDEN_RUN - 1)])
      expect(set.has(edge(i))).toBe(false);
    for (const i of [1, tail(0)]) expect(set.has(edge(i))).toBe(true);
    expect(ids.length).toBeLessThan((await readAll(member, 300)).ids.length);
  });

  it("member: include_inactive paging returns inactive edges across pages", async () => {
    const all = specs.map(([i]) => edge(i)).sort();
    const got = await readAll(member, 50, undefined, undefined, true);
    expect(got.ids).toEqual(all);
    expect(got.ids.length).toBeGreaterThan(expected(false).length);
  });

  it("an edge larger than the read budget still returns 413", async () => {
    await expect(reader.queryEdges(member, bigProject)).rejects.toMatchObject({
      status: 413,
      code: "edge_too_large",
    });
  });

  it("visitor: a hidden run longer than the scan budget continues through nextCursor", async () => {
    const got = await readAll(visitor, 50);
    expect(got.shortPages).toBeGreaterThan(0);
    expect(got.ids).toContain(edge(tail(TAIL - 1)));
  });

  it("answers limit 50 on a large project well inside the 3 s statement timeout", async () => {
    for (const principal of [member, visitor]) {
      const started = performance.now();
      const page = await reader.queryEdges(principal, project, undefined, undefined, 50);
      expect(page.edges).toHaveLength(50);
      expect(page.truncated).toBe(true);
      expect(performance.now() - started).toBeLessThan(2500);
    }
  });
});
