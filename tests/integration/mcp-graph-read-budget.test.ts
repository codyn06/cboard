import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";

// MCP get_graph_node, query_graph_edges, graph_changed_since, graph_activity and graph_paths
// results must stay small enough for Claude Code to show inline, and their continuation must
// resume exactly after the last item returned.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});
const source = [{ kind: "url" as const, ref: "https://example.org/budget" }];
const BUDGET = 24000;
type Data = {
  node: { id: string };
  edges: { id: string }[];
  changes: { kind: string; id: string }[];
  items: unknown[];
  truncated?: boolean;
  nextCursor?: string;
  nextEdgeCursor?: string;
  notice?: string;
};
const unwrap = (r: { content: unknown }) => {
  const text = (r.content as { text: string }[])[0]?.text ?? "";
  return { size: Buffer.byteLength(text), data: (JSON.parse(text) as { data: Data }).data };
};

describe("MCP graph read size budget", () => {
  it("keeps node, edge, change and activity reads inline-sized and pages without gaps", async () => {
    const project = newId(),
      user = newId(),
      agent = newId(),
      grant = newId();
    await w.owner.query("INSERT INTO projects VALUES($1,'budget test','public',$2)", [
      project,
      user,
    ]);
    await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
    await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'test')", [agent, user]);
    await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
      grant,
      agent,
      project,
      user,
      ["graph:read", "graph:contribute", "graph:context"],
    ]);
    const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
    const access = new AccessService(w.runtimePool);
    const principal = await access.authenticate(`Bearer ${pat.token}`);
    const service = new ContributionService(w.runtimePool, access);
    const node = (title: string, body: string, ref?: string) => ({
      type: "claim",
      title,
      body,
      provenance: source,
      ...(ref ? { ref } : {}),
    });
    const hubs = await service.submitContribution(principal, project, {
      contributionId: newId(),
      nodes: [
        node("Hub small", "hub body " + "h".repeat(2000)),
        node("Hub big", "big body " + "B".repeat(8000)),
      ],
      edges: [],
    });
    expect(hubs.status).toBe("applied");
    const [hub, bigHub] = hubs.nodeIds as [string, string];
    const edgeIds: string[] = [];
    for (let batch = 0; batch < 16; batch++) {
      const r = await service.submitContribution(principal, project, {
        contributionId: newId(),
        nodes: Array.from({ length: 25 }, (_, i) =>
          node(
            `Leaf ${newId()} ${randomBytes(6).toString("hex")}`,
            `leaf ${randomBytes(12).toString("hex")} ${"l".repeat(200)}`,
            `l${String(i)}`,
          ),
        ),
        edges: Array.from({ length: 25 }, (_, i) => ({
          type: "references",
          from: `l${String(i)}`,
          to: batch % 2 ? bigHub : hub,
          provenance: source,
        })),
      });
      expect(r, JSON.stringify(r).slice(0, 600)).toMatchObject({ status: "applied" });
      edgeIds.push(...r.edgeIds);
    }
    const secret = randomBytes(48);
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const client = new Client({ name: "budget", version: "1" });
    const call = async (name: string, args: Record<string, unknown>) =>
      unwrap(await client.callTool({ name, arguments: { project_id: project, ...args } }));
    try {
      await client.connect(
        new StreamableHTTPClientTransport(new URL(url + "/mcp"), {
          requestInit: { headers: { authorization: `Bearer ${pat.token}` } },
        }),
      );
      // get_graph_node: a hub with 200 edges, and a hub with a long body.
      for (const [id, edges] of [
        [hub, 200],
        [bigHub, 200],
      ] as const) {
        const seen: string[] = [];
        let cursor: string | undefined;
        let pages = 0;
        for (let guard = 0; guard < 400; guard++) {
          const page = await call("get_graph_node", { node_id: id, edge_cursor: cursor });
          expect(page.size).toBeLessThanOrEqual(BUDGET);
          expect(page.data.node.id).toBe(id);
          const ids = (page.data.edges as { id: string }[]).map((e) => e.id);
          expect(ids.length).toBeGreaterThan(0);
          seen.push(...ids);
          pages++;
          if (!page.data.truncated) break;
          expect(page.data.nextEdgeCursor).toBe(ids.at(-1));
          expect(page.data.notice).toContain("size budget");
          cursor = page.data.nextEdgeCursor;
        }
        expect(new Set(seen).size).toBe(seen.length);
        expect(seen.length).toBe(edges);
        expect(pages).toBeGreaterThan(1);
      }

      // query_graph_edges: the most the tool allows, then the cursor chain covers every edge.
      const edges: string[] = [];
      let cursor: string | undefined;
      for (let guard = 0; guard < 100; guard++) {
        const page = await call("query_graph_edges", { limit: 300, cursor });
        expect(page.size).toBeLessThanOrEqual(BUDGET);
        const ids = (page.data.edges as { id: string }[]).map((e) => e.id);
        edges.push(...ids);
        if (!page.data.truncated) break;
        expect(page.data.nextCursor).toBe(ids.at(-1));
        cursor = page.data.nextCursor;
      }
      expect([...edges].sort()).toEqual([...edgeIds].sort());

      // graph_changed_since: every node and edge changed after revision 0, paged.
      const changes: string[] = [];
      cursor = undefined;
      for (let guard = 0; guard < 100; guard++) {
        const page = await call("graph_changed_since", { revision: 0, limit: 100, cursor });
        expect(page.size).toBeLessThanOrEqual(BUDGET);
        changes.push(
          ...(page.data.changes as { kind: string; id: string }[]).map((c) => c.kind + c.id),
        );
        if (!page.data.truncated) break;
        cursor = page.data.nextCursor;
      }
      expect(new Set(changes).size).toBe(changes.length);
      expect(changes.length).toBe(2 + 400 + edgeIds.length);

      // graph_activity: 16 contributions with 50 ids each do not fit one page.
      const activity = await call("graph_activity", { limit: 100 });
      expect(activity.size).toBeLessThanOrEqual(BUDGET);
      expect(activity.data.truncated).toBe(true);
      expect(activity.data.notice).toContain("lower limit");
      expect(activity.data.items.length).toBeGreaterThan(0);
      expect(activity.data.items.length).toBeLessThan(17);
      const small = await call("graph_activity", { limit: 5 });
      expect(small.size).toBeLessThanOrEqual(BUDGET);
      expect(small.data.truncated).toBeUndefined();
      expect(small.data.items).toHaveLength(5);

      // graph_paths stays small.
      const path = await call("graph_paths", { from: hub, to: bigHub });
      expect(path.size).toBeLessThanOrEqual(BUDGET);
    } finally {
      await client.close();
      await new Promise((r) => server.close(r));
    }
  }, 120000);
});
