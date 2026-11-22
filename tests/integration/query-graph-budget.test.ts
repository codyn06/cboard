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

// MCP query_graph results must stay small enough for Claude Code to show inline.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});
const source = [{ kind: "url" as const, ref: "https://example.org/budget" }];
type Page = {
  nodes: { id: string; body: string; bodyTruncated?: boolean }[];
  truncated: boolean;
  nextCursor?: string;
};
const unwrap = (r: { content: unknown }) => {
  const text = (r.content as { text: string }[])[0]?.text ?? "";
  return { size: Buffer.byteLength(text), data: (JSON.parse(text) as { data: Page }).data };
};

describe("MCP query_graph size budget", () => {
  it("keeps default and large reads inline-sized, pages without duplicates, keeps lookups", async () => {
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
    const ids: string[] = [];
    for (let batch = 0; batch < 5; batch++) {
      const r = await service.submitContribution(principal, project, {
        contributionId: newId(),
        nodes: Array.from({ length: 30 }, (_, i) => ({
          type: "claim",
          title: `Budgetword ${newId()} ${randomBytes(6).toString("hex")} ${String(batch * 30 + i)}`,
          body: `budgetword ${randomBytes(8).toString("hex")} ${"long body text ".repeat(120)}`,
          provenance: source,
        })),
        edges: [],
      });
      expect(r.status).toBe("applied");
      ids.push(...r.nodeIds);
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
    const call = async (args: Record<string, unknown>) =>
      unwrap(
        await client.callTool({ name: "query_graph", arguments: { project_id: project, ...args } }),
      );
    try {
      await client.connect(
        new StreamableHTTPClientTransport(new URL(url + "/mcp"), {
          requestInit: { headers: { authorization: `Bearer ${pat.token}` } },
        }),
      );
      const first = await call({ text: "budgetword" });
      expect(first.size).toBeLessThanOrEqual(24000);
      expect(first.data.truncated).toBe(true);
      expect(first.data.nextCursor).toBe(first.data.nodes.at(-1)?.id);
      expect(first.data.nodes.length).toBeLessThanOrEqual(20);
      expect(first.data.nodes.every((x) => x.body.length <= 300 && x.bodyTruncated)).toBe(true);
      // Follow nextCursor to the end: every page is inline-sized, no node repeats.
      const seen: string[] = [];
      let page = first;
      for (let guard = 0; guard < 60; guard++) {
        expect(page.size).toBeLessThanOrEqual(24000);
        seen.push(...page.data.nodes.map((x) => x.id));
        if (!page.data.truncated || !page.data.nextCursor) break;
        page = await call({ text: "budgetword", cursor: page.data.nextCursor });
      }
      expect(new Set(seen).size).toBe(seen.length);
      expect(seen.length).toBe(150);
      // An explicit large limit still fits the budget.
      const big = await call({ text: "budgetword", limit: 300 });
      expect(big.size).toBeLessThanOrEqual(24000);
      expect(big.data.truncated).toBe(true);
      // Lookups and traversal keep working.
      const target = ids[3] ?? "";
      const byId = await call({ node_id: target });
      expect(byId.data.nodes.map((x) => x.id)).toEqual([target]);
      const walk = await call({ node_id: target, depth: 1 });
      expect(walk.data.nodes.map((x) => x.id)).toContain(target);
    } finally {
      await client.close();
      await new Promise((r) => server.close(r));
    }
  });
});
