import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { AccessService } from "@cboard/access";
import { GraphReader } from "../../packages/graph/src/read.js";
import { createNodePublic, markNodesPublic, setupUrls } from "./harness.js";

const schema = "graph_search_" + randomUUID().replaceAll("-", "");
const project = randomUUID(),
  human = randomUUID();
const principal = { kind: "anonymous" } as const;
let owner: pg.Pool, runtime: pg.Pool, reader: GraphReader;
const ids: Record<string, string> = {};
const idOf = (key: string): string => ids[key] ?? "";

const nodes: [string, string, string, string][] = [
  // [key, type, title, body]
  ["exact", "requirement", "Auth sign-in for clients", "OAuth flow for MCP clients"],
  ["body", "decision", "Session policy", "Clients use OAuth for sign-in to the service"],
  ["partial", "requirement", "Rate budget", "Only the word sign appears here"],
];
for (let i = 0; i < 12; i++)
  nodes.push([`bulk${String(i)}`, "requirement", `Common token ${String(i)}`, "common token body"]);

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
  await owner.query("INSERT INTO projects VALUES($1,'Search','public',$2)", [project, human]);
  await owner.query("INSERT INTO graph_sequences VALUES($1,50)", [project]);
  const c = await owner.connect();
  try {
    await c.query(`SET search_path TO ${schema}, public`);
    await c.query("BEGIN");
    await c.query(
      "INSERT INTO graph_contributions(project_id,id,actor_id,digest,receipt,graph_revision) VALUES($1,'fixture',$2,'fixture','{}',50)",
      [project, human],
    );
    for (const [i, [key, type, title, body]] of nodes.entries()) {
      const id = randomUUID();
      ids[key] = id;
      await c.query("INSERT INTO graph_node_heads VALUES($1,$2,1)", [project, id]);
      await c.query(
        `INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,client_key,properties,derivation,lifecycle,created_by,contribution_id,graph_revision)
        VALUES($1,$2::uuid,1,$3,$4,$5,'{}','fixture',$2::text,'{}','extracted','active',$6,'fixture',$7)`,
        [project, id, type, title, body, human, i + 1],
      );
      await c.query("INSERT INTO graph_node_provenance VALUES($1,$2,1,0,$3)", [
        project,
        id,
        { kind: "url", ref: "https://example.com" },
      ]);
    }
    await c.query("COMMIT");
    await markNodesPublic(c, project, Object.values(ids));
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
    authorize: async (p: { kind: string }, pid: string, _a: string, c?: pg.PoolClient) => {
      if (!c) throw new Error("Transaction client required");
      const r = await c.query<Record<string, unknown>>("SELECT * FROM projects WHERE id=$1", [pid]);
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

async function pageAll(text: string, limit: number): Promise<string[]> {
  const out: string[] = [];
  let cursor: string | undefined;
  for (let i = 0; i < 50; i++) {
    const r = await reader.queryGraph(principal, project, {
      text,
      limit,
      ...(cursor ? { cursor } : {}),
    });
    out.push(...r.nodes.map((n) => n.id));
    if (!r.truncated) return out;
    cursor = r.nextCursor;
  }
  throw new Error("pagination did not terminate");
}

describe("ranked text search", () => {
  it("ranks the best match first and adds any-word matches below", async () => {
    const got = (
      await reader.queryGraph(principal, project, { text: "OAuth sign-in clients" })
    ).nodes.map((n) => n.id);
    expect(got[0]).toBe(idOf("exact"));
    expect(got).toContain(idOf("body"));
    // Fewer than 5 all-word matches, so the any-word match follows the strict ones.
    expect(got).toContain(idOf("partial"));
    expect(got.indexOf(idOf("partial"))).toBeGreaterThan(got.indexOf(idOf("body")));
  });

  it("does not add any-word matches when enough strict matches exist", async () => {
    const r = await reader.queryGraph(principal, project, { text: "common token" });
    expect(r.nodes).toHaveLength(12);
    expect(r.nodes.every((n) => n.title.startsWith("Common token"))).toBe(true);
  });

  it("pages in stable rank order without duplicates or gaps", async () => {
    const all = (await reader.queryGraph(principal, project, { text: "common token" })).nodes.map(
      (n) => n.id,
    );
    const paged = await pageAll("common token", 5);
    expect(paged).toEqual(all);
    expect(new Set(paged).size).toBe(paged.length);
  });

  it("pages across the strict/any-word tier boundary", async () => {
    const all = (
      await reader.queryGraph(principal, project, { text: "OAuth sign-in clients" })
    ).nodes.map((n) => n.id);
    expect(await pageAll("OAuth sign-in clients", 1)).toEqual(all);
  });

  it("ends the listing when the cursor is no longer in the result set", async () => {
    // An unknown cursor (e.g. a node that dropped out between pages) must not restart at page 1.
    const r = await reader.queryGraph(principal, project, {
      text: "common token",
      limit: 5,
      cursor: randomUUID(),
    });
    expect(r.nodes).toHaveLength(0);
    expect(r.truncated).toBe(false);
    // A cursor from another query's result set behaves the same way.
    const other = await reader.queryGraph(principal, project, {
      text: "OAuth sign-in clients",
      limit: 5,
      cursor: idOf("bulk0"),
    });
    expect(other.nodes).toHaveLength(0);
  });

  it("respects -negated words in the any-word fallback", async () => {
    const got = (
      await reader.queryGraph(principal, project, { text: "OAuth sign-in clients -word" })
    ).nodes.map((n) => n.id);
    expect(got).toContain(idOf("exact"));
    expect(got).not.toContain(idOf("partial"));
  });

  it("handles punctuation-only, stop-word-only and 'or' text without error", async () => {
    await expect(reader.queryGraph(principal, project, { text: "?!" })).resolves.toBeDefined();
    await expect(
      reader.queryGraph(principal, project, { text: "the and of" }),
    ).resolves.toBeDefined();
    const got = (
      await reader.queryGraph(principal, project, { text: "budget or policy" })
    ).nodes.map((n) => n.id);
    expect(got).toEqual(expect.arrayContaining([idOf("partial"), idOf("body")]));
  });

  it("keeps id order for non-text queries", async () => {
    const r = await reader.queryGraph(principal, project, { types: ["requirement"] });
    const got = r.nodes.map((n) => n.id);
    expect(got).toEqual([...got].sort());
  });
});
