import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import type { AccessService } from "@cboard/access";
import { GraphReader } from "../../packages/graph/src/read.js";
import { GraphError } from "../../packages/graph/src/types.js";
import { renderView } from "../../packages/graph/src/views.js";
import { createNodePublic, markNodesPublic, setupUrls } from "./harness.js";

// Isolated schema: migration registration and the real access schema are integrated elsewhere.
// This contract fixture authorizes against live project rows using the reader's transaction client.
const schema = "graph_reads_" + randomUUID().replaceAll("-", "");
const project = randomUUID(),
  human = randomUUID(),
  publicNode = randomUUID(),
  privateNode = randomUUID(),
  contextNode = randomUUID(),
  other = randomUUID();
const hiddenEdge = randomUUID(),
  publicEdge = randomUUID();
let owner: pg.Pool, runtime: pg.Pool, reader: GraphReader;
let allow = true,
  calls = 0;
const principal = { kind: "anonymous" } as const;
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
  await owner.query(
    await readFile(
      new URL("../../packages/postgres/migrations/006_typed_graph.sql", import.meta.url),
      "utf8",
    ),
  );
  await createNodePublic(owner);
  await owner.query("INSERT INTO projects VALUES($1,$2,$3,$4)", [
    project,
    "Read fixture",
    "public",
    human,
  ]);
  await owner.query("INSERT INTO graph_sequences VALUES($1,9)", [project]);
  const c = await owner.connect();
  try {
    await c.query(`SET search_path TO ${schema}, public`);
    await c.query("BEGIN");
    await c.query(
      "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,'fixture',$2,'fixture',$3,9)",
      [project, human, { secret: "receipt must never be returned" }],
    );
    for (const [i, node] of [publicNode, privateNode, contextNode, other].entries()) {
      await c.query("INSERT INTO graph_node_heads VALUES($1,$2,1)", [project, node]);
      await c.query(
        `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
        VALUES($1,$2::uuid,1,$3,$4,$5,'{}','fixture',$2::text,'{}','extracted','active',$6,'fixture',$7)`,
        [
          project,
          node,
          i === 2 ? "file" : "requirement",
          i === 1 ? "secret repository requirement" : "Public requirement " + String(i),
          "A".repeat(8000),
          human,
          i + 1,
        ],
      );
      await c.query("INSERT INTO graph_node_provenance VALUES($1,$2,1,0,$3)", [
        project,
        node,
        i === 1
          ? {
              kind: "repo",
              repo: "secret",
              commit: "a".repeat(40),
              path: "secret.ts",
              startLine: 1,
              endLine: 1,
            }
          : { kind: "url", ref: "https://example.com" },
      ]);
    }
    for (const [edge, to] of [
      [hiddenEdge, privateNode],
      [publicEdge, other],
    ]) {
      await c.query("INSERT INTO graph_edge_heads VALUES($1,$2,1)", [project, edge]);
      await c.query(
        `INSERT INTO graph_edges(project_id,id,revision,type,from_id,to_id,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
        VALUES($1,$2,1,'tests',$3,$4,'{}','extracted','active',$5,'fixture',8)`,
        [project, edge, publicNode, to, human],
      );
      await c.query("INSERT INTO graph_edge_provenance VALUES($1,$2,1,0,$3)", [
        project,
        edge,
        { kind: "url", ref: "https://example.com" },
      ]);
    }
    await c.query("COMMIT");
    await markNodesPublic(c, project, [publicNode, other]);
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
    authorize: async (p: { kind: string }, pid: string, _action: string, c?: pg.PoolClient) => {
      calls++;
      if (!allow) throw new Error("revoked");
      expect(c).toBeDefined();
      if (!c) throw new Error("Transaction client required");
      const r = await c.query<{
        id: string;
        title: string;
        visibility: "private" | "public";
        owner_id: string;
      }>("SELECT * FROM projects WHERE id=$1", [pid]);
      return { ...r.rows[0], readContext: p.kind !== "anonymous" };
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

describe("bounded production graph reads", () => {
  it("logs the timed-out reader statement without parameter values", async () => {
    const client = await runtime.connect();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    let statement = "";
    const originalQuery = client.query.bind(client);
    const query = vi.spyOn(client, "query").mockImplementation(
      // eslint-disable-next-line @typescript-eslint/no-misused-promises -- pg also declares callback overloads; this read uses promises.
      new Proxy(originalQuery, {
        async apply(target, _receiver, args: unknown[]) {
          const sql = args[0];
          if (typeof sql === "string" && sql.startsWith("WITH")) {
            statement = sql.replace(/\s+/g, " ").trim();
            await (Reflect.apply(target, client, [
              "SET LOCAL statement_timeout='1ms'",
            ]) as Promise<unknown>);
            return Reflect.apply(target, client, ["SELECT pg_sleep(0.1)"]) as Promise<unknown>;
          }
          return Reflect.apply(target, client, args) as Promise<unknown>;
        },
      }),
    );
    // This is the pool's only client; the read will borrow it with the query spy installed.
    client.release();
    try {
      const failure: unknown = await reader.queryEdges(principal, project).catch((e: unknown) => e);
      expect(failure).toBeInstanceOf(GraphError);
      expect(failure).toMatchObject({ status: 503, code: "TIMEOUT" });
      expect(warn).toHaveBeenCalledTimes(1);
      const line: unknown = warn.mock.calls[0]?.[0];
      expect(typeof line).toBe("string");
      if (typeof line !== "string") throw new Error("Expected JSON warning");
      expect(statement).not.toBe("");
      const log = JSON.parse(line) as Record<string, unknown>;
      expect(log).toMatchObject({
        component: "graph",
        event: "read_timeout",
        step: `${statement.slice(0, 40)}...${statement.slice(-80)}`,
        queries: 6,
      });
      for (const field of ["statementMs", "readMs", "connectMs"])
        expect(typeof log[field]).toBe("number");
      for (const field of ["total", "idle", "waiting"])
        expect(log.pool).toHaveProperty(field, expect.any(Number));
      expect(line).not.toContain(project);
      expect(line).not.toMatch(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/i);
      expect(Object.getOwnPropertyDescriptor(client, "query")?.value as unknown).toBe(query);
    } finally {
      query.mockRestore();
      warn.mockRestore();
    }
  });
  it("filters repository provenance before search, including planning nodes", async () => {
    const result = await reader.queryGraph(principal, project, { text: "secret" });
    expect(result.nodes).toEqual([]);
    const member = await reader.queryGraph({ kind: "human", id: human }, project, {
      text: "secret",
    });
    expect(member.nodes.map((n) => n.id)).toEqual([privateNode]);
  });
  it("hides context, hidden endpoints, changes and receipt material", async () => {
    const result = await reader.queryGraph(principal, project, {});
    expect(new Set(result.nodes.map((n) => n.id))).toEqual(new Set([publicNode, other]));
    expect(result.edges.map((e) => e.id)).toEqual([publicEdge]);
    await expect(reader.getNode(principal, project, privateNode)).rejects.toMatchObject({
      status: 404,
    });
    const delta = await reader.changedSince(principal, project, 0);
    expect(
      delta.changes.some(
        (c) => c.id === privateNode || c.id === contextNode || c.id === hiddenEdge,
      ),
    ).toBe(false);
    expect(JSON.stringify(await reader.activity(principal, project))).not.toContain("receipt");
    const view = await renderView(reader, principal, project, "prd");
    expect(view.markdown).not.toContain("secret");
    expect(view.markdown).toContain("tests");
    expect(view.markdown).toContain("Body truncated");
  });
  it("traverses only visible endpoints and bounds payloads", async () => {
    const result = await reader.queryGraph(principal, project, { nodeId: publicNode, depth: 2 });
    expect(result.nodes.some((n) => n.id === privateNode)).toBe(false);
    expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThanOrEqual(75000);
    const paths = await reader.paths(principal, project, publicNode, other);
    expect(paths.path).toEqual([publicNode, other]);
    await expect(reader.paths(principal, project, publicNode, privateNode)).rejects.toMatchObject({
      status: 404,
    });
  });
  it("filters incident edges by direction, relation and visibility while retaining provenance", async () => {
    expect((await reader.queryGraph(principal, project, { nodeId: publicNode })).edges).toEqual([]);
    const incident = { nodeId: publicNode, incidentEdges: true } as const;
    expect(
      (
        await reader.queryGraph(principal, project, {
          ...incident,
          direction: "out",
          relations: ["tests"],
        })
      ).edges,
    ).toMatchObject([
      {
        id: publicEdge,
        from: publicNode,
        to: other,
        provenance: [{ kind: "url", ref: "https://example.com" }],
      },
    ]);
    expect(
      (await reader.queryGraph(principal, project, { ...incident, direction: "in" })).edges,
    ).toEqual([]);
    expect(
      (await reader.queryGraph(principal, project, { ...incident, relations: ["depends_on"] }))
        .edges,
    ).toEqual([]);
    expect(
      (
        await reader.queryGraph(principal, project, { ...incident, nodeId: other, direction: "in" })
      ).edges.map((edge) => edge.id),
    ).toEqual([publicEdge]);
  });
  it("paginates changes without losing tied graph revisions", async () => {
    const first = await reader.changedSince(principal, project, 0, 1);
    expect(first.truncated).toBe(true);
    expect(first.nextCursor).toBeDefined();
    const second = await reader.changedSince(principal, project, 0, 1, first.nextCursor);
    expect(second.changes[0]?.id).not.toEqual(first.changes[0]?.id);
  });
  it("checks live authorization on every read and rejects malformed bounds", async () => {
    const before = calls;
    await reader.activity(principal, project);
    expect(calls).toBe(before + 1);
    allow = false;
    try {
      await expect(reader.queryGraph(principal, project, {})).rejects.toThrow("revoked");
    } finally {
      allow = true;
    }
    await expect(
      reader.queryGraph(principal, project, { includeInactive: true }),
    ).rejects.toMatchObject({ status: 403 });
    await expect(reader.queryGraph(principal, project, { limit: 301 })).rejects.toMatchObject({
      status: 400,
    });
    await expect(
      reader.queryGraph(principal, project, { cursor: "invalid" }),
    ).rejects.toMatchObject({ status: 400 });
  });
  it("keeps byte-trimmed seed pages resumable", async () => {
    const c = await owner.connect();
    try {
      await c.query("BEGIN");
      for (let i = 0; i < 12; i++) {
        const node = randomUUID();
        await c.query("INSERT INTO graph_node_heads VALUES($1,$2,1)", [project, node]);
        await c.query(
          `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
          VALUES($1,$2,1,'risk','Large visible node',$3,'{}','fixture','{}','extracted','active',$4,'fixture',9)`,
          [project, node, "A".repeat(8000), human],
        );
        await c.query("INSERT INTO graph_node_provenance VALUES($1,$2,1,0,$3)", [
          project,
          node,
          { kind: "url", ref: "https://example.com" },
        ]);
        await markNodesPublic(c, project, [node]);
      }
      await c.query("COMMIT");
    } catch (e) {
      await c.query("ROLLBACK");
      throw e;
    } finally {
      c.release();
    }
    const seen = new Set<string>();
    let cursor: string | undefined;
    for (let page = 0; page < 10; page++) {
      const result = await reader.queryGraph(principal, project, {
        limit: 300,
        ...(cursor ? { cursor } : {}),
      });
      expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThanOrEqual(75000);
      for (const node of result.nodes) {
        expect(seen.has(node.id)).toBe(false);
        seen.add(node.id);
      }
      if (!result.truncated) break;
      expect(result.nextCursor).toBeDefined();
      cursor = result.nextCursor;
    }
    expect(seen.size).toBe(14);
  });
  describe("since (incremental head reads, #145)", () => {
    const member = { kind: "human", id: human } as const;
    it("returns only node heads changed after the given graph revision", async () => {
      const all = await reader.queryGraph(principal, project, { types: ["requirement"] });
      const after = await reader.queryGraph(principal, project, {
        types: ["requirement"],
        since: 1,
      });
      expect(all.nodes.map((n) => n.id)).toContain(publicNode);
      expect(after.nodes.map((n) => n.id)).toEqual([other]);
      const none = await reader.queryGraph(principal, project, { since: 100 });
      expect(none.nodes).toEqual([]);
    });
    it("returns only edge heads changed after the given graph revision", async () => {
      const all = await reader.queryEdges(principal, project);
      expect(all.edges.map((e) => e.id)).toEqual([publicEdge]);
      const same = await reader.queryEdges(principal, project, undefined, undefined, 200, false, 7);
      expect(same.edges.map((e) => e.id)).toEqual([publicEdge]);
      const none = await reader.queryEdges(principal, project, undefined, undefined, 200, false, 8);
      expect(none.edges).toEqual([]);
      expect(none.revision).toBeGreaterThanOrEqual(8);
    });
    it("includes superseded heads with includeInactive and rejects bad values", async () => {
      const node = randomUUID();
      const c = await owner.connect();
      try {
        await c.query("BEGIN");
        await c.query("INSERT INTO graph_node_heads VALUES($1,$2,1)", [project, node]);
        await c.query(
          `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
          VALUES($1,$2,1,'risk','Superseded node','x','{}','fixture','{}','extracted','superseded',$3,'fixture',500)`,
          [project, node, human],
        );
        await c.query("COMMIT");
      } catch (e) {
        await c.query("ROLLBACK");
        throw e;
      } finally {
        c.release();
      }
      const active = await reader.queryGraph(member, project, { since: 499 });
      expect(active.nodes).toEqual([]);
      const inactive = await reader.queryGraph(member, project, {
        since: 499,
        includeInactive: true,
      });
      expect(inactive.nodes.map((n) => [n.id, n.lifecycle])).toEqual([[node, "superseded"]]);
      for (const bad of [-1, 1.5])
        await expect(reader.queryGraph(principal, project, { since: bad })).rejects.toMatchObject({
          status: 400,
        });
      await expect(
        reader.queryGraph(principal, project, { since: 1, text: "node" }),
      ).rejects.toMatchObject({ status: 400 });
      await expect(
        reader.queryGraph(principal, project, { since: 1, nodeId: publicNode, depth: 1 }),
      ).rejects.toMatchObject({ status: 400 });
    });
  });
});
