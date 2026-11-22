// #60: trimming a graph read to its byte budget. One ordinary read of a large page used to
// re-serialize the whole result per dropped item, blocking the hosted instance until its health
// check failed. Paging must stay exactly as it was: the snapshot was recorded from the original
// (per-item re-serializing) implementation and is the oracle for every page.
import { readFile } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { AccessService } from "@cboard/access";
import { GraphReader } from "../../packages/graph/src/read.js";
import { createNodePublic, markVisibleNodesPublic, setupUrls } from "./harness.js";

const schema = "graph_budget_" + randomUUID().replaceAll("-", "");
const project = "019a6000-0000-7000-8000-000000000001";
const human = "019a6000-0000-7000-8000-000000000002";
const NODES = 320;
const EDGES = 700;
// Deterministic ids keep the recorded pages stable across runs.
const nodeId = (i: number) => `019a6000-0000-7000-8001-${i.toString(16).padStart(12, "0")}`;
const edgeId = (i: number) => `019a6000-0000-7000-8002-${i.toString(16).padStart(12, "0")}`;
const HUB = nodeId(0);
const principal = { kind: "human", id: human } as const;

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
  await owner.query(
    await readFile(
      new URL("../../packages/postgres/migrations/006_typed_graph.sql", import.meta.url),
      "utf8",
    ),
  );
  await owner.query("INSERT INTO projects VALUES($1,'Budget fixture','private',$2)", [
    project,
    human,
  ]);
  await owner.query("INSERT INTO graph_sequences VALUES($1,1)", [project]);
  const nodes = Array.from({ length: NODES }, (_, i) => i);
  // Edges: the first 400 touch the hub (a node read over its budget); the rest spread out.
  const edges = Array.from({ length: EDGES }, (_, i): [number, number, number] =>
    i < 400 ? [i, 0, 1 + (i % (NODES - 1))] : [i, (i * 7 + 3) % NODES, (i * 13 + 5) % NODES],
  );
  const url = JSON.stringify({ kind: "url", ref: "https://example.com/budget" });
  const c = await owner.connect();
  try {
    await c.query(`SET search_path TO ${schema}, public`);
    await c.query("BEGIN");
    await c.query(
      "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,'fixture',$2,'fixture','{}',1)",
      [project, human],
    );
    await c.query(`INSERT INTO graph_node_heads SELECT $1, id, 1 FROM unnest($2::uuid[]) AS id`, [
      project,
      nodes.map(nodeId),
    ]);
    // Bodies of varying size, so the budget falls at different places on each page.
    await c.query(
      `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
       SELECT $1, id, 1, 'requirement', 'Budget node ' || i, repeat('b', (i * 977) % 8000), '{}',
              'default', '{}', 'extracted', 'active', $2, 'fixture', 1
         FROM unnest($3::uuid[], $4::int[]) AS t(id, i)`,
      [project, human, nodes.map(nodeId), nodes],
    );
    await c.query(
      `INSERT INTO graph_node_provenance SELECT $1, id, 1, 0, $3::jsonb FROM unnest($2::uuid[]) AS id`,
      [project, nodes.map(nodeId), url],
    );
    await c.query(`INSERT INTO graph_edge_heads SELECT $1, id, 1 FROM unnest($2::uuid[]) AS id`, [
      project,
      edges.map(([i]) => edgeId(i)),
    ]);
    await c.query(
      `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
       SELECT $1, id, 1, 'depends_on', f, t, jsonb_build_object('note', repeat('e', (i * 53) % 900)),
              'extracted', 'active', $2, 'fixture', 1
         FROM unnest($3::uuid[], $4::uuid[], $5::uuid[], $6::int[]) AS x(id, f, t, i)`,
      [
        project,
        human,
        edges.map(([i]) => edgeId(i)),
        edges.map(([, f]) => nodeId(f)),
        edges.map(([, , t]) => nodeId(t)),
        edges.map(([i]) => i),
      ],
    );
    await c.query(
      `INSERT INTO graph_edge_provenance SELECT $1, id, 1, 0, $3::jsonb FROM unnest($2::uuid[]) AS id`,
      [project, edges.map(([i]) => edgeId(i)), url],
    );
    await c.query("COMMIT");
    await markVisibleNodesPublic(c);
  } catch (e) {
    await c.query("ROLLBACK");
    throw e;
  } finally {
    c.release();
  }
  runtime = new pg.Pool({
    connectionString: urls.runtime,
    options: `-c search_path=${schema},public`,
  });
  const access = {
    authorize: async (_p: unknown, pid: string, _action: string, client?: pg.PoolClient) => {
      if (!client) throw new Error("Transaction client required");
      const r = await client.query<Record<string, unknown>>("SELECT * FROM projects WHERE id=$1", [
        pid,
      ]);
      return { ...r.rows[0], readContext: true };
    },
  } as unknown as AccessService;
  reader = new GraphReader(runtime, access);
});

afterAll(async () => {
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- beforeAll may fail before assigning pools.
  await runtime?.end();
  // eslint-disable-next-line @typescript-eslint/no-unnecessary-condition -- beforeAll may fail before assigning pools.
  if (owner) {
    await owner.query(`DROP SCHEMA IF EXISTS ${schema} CASCADE`);
    await owner.end();
  }
});

const short = (id: string) => id.slice(-4);
const bytes = (v: unknown) => Buffer.byteLength(JSON.stringify(v), "utf8");

/** Walks every page of a query and records what each page returned (ids, flags, cursor). */
async function walkQuery(incidentEdges: boolean) {
  const pages: unknown[] = [];
  for (let cursor: string | undefined; ;) {
    const r = await reader.queryGraph(principal, project, {
      limit: 300,
      incidentEdges,
      ...(cursor ? { cursor } : {}),
    });
    expect(bytes(r)).toBeLessThanOrEqual(75000);
    pages.push({
      nodes: r.nodes.map((n) => short(n.id)).join(" "),
      edges: r.edges.map((e) => short(e.id)).join(" "),
      truncated: r.truncated,
      nextCursor: r.nextCursor && short(r.nextCursor),
    });
    if (!r.truncated || !r.nextCursor) break;
    cursor = r.nextCursor;
  }
  return pages;
}

describe("graph reads trimmed to the byte budget (#60)", () => {
  it("pages a query exactly as before", async () => {
    expect(await walkQuery(false)).toMatchSnapshot();
  });

  it("pages a query with incident edges exactly as before", async () => {
    expect(await walkQuery(true)).toMatchSnapshot();
  });

  it("pages a node's edges exactly as before", async () => {
    const pages: unknown[] = [];
    for (let cursor: string | undefined; ;) {
      const r = await reader.getNode(principal, project, HUB, cursor);
      expect(bytes(r)).toBeLessThanOrEqual(75000);
      pages.push({
        edges: r.edges.map((e) => short(e.id)).join(" "),
        truncated: r.truncated,
        nextEdgeCursor: r.nextEdgeCursor && short(r.nextEdgeCursor),
      });
      if (!r.truncated || !r.nextEdgeCursor) break;
      cursor = r.nextEdgeCursor;
    }
    expect(pages).toMatchSnapshot();
  });

  it("trims a large page without re-serializing it per dropped item", async () => {
    await reader.queryGraph(principal, project, { limit: 300 }); // warm up the connection
    const started = performance.now();
    const r = await reader.queryGraph(principal, project, { limit: 300, incidentEdges: true });
    const elapsed = performance.now() - started;
    expect(r.truncated).toBe(true);
    expect(elapsed).toBeLessThan(750);
  });
});
