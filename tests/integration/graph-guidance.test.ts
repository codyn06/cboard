/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs are asserted from successful fixture contributions. */
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphHealthService } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";

let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});
const source = [{ kind: "url" as const, ref: "https://example.org/guidance" }];
async function fixture() {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'guidance test','public',$2)", [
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
  return {
    project,
    pat,
    principal,
    service: new ContributionService(w.runtimePool, access),
    health: new GraphHealthService(w.runtimePool, access),
  };
}
const n = (type: string, title: string, extra: Record<string, unknown> = {}) => ({
  type,
  title,
  body: title,
  provenance: source,
  ...extra,
});
const data = (r: { content: unknown }): unknown =>
  (JSON.parse((r.content as { text: string }[])[0]!.text) as { data: unknown }).data;

describe("contribution warnings", () => {
  it("warns on orphans, unknown status and weak mentions without blocking, and stores them", async () => {
    const f = await fixture();
    const base = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [n("requirement", "Alpha requirement text"), n("task", "Quartz sampling job")],
      edges: [],
    });
    expect(base.status).toBe("applied");
    expect(base.warnings.map((x) => x.code)).toEqual(["ORPHAN_NODE", "ORPHAN_NODE"]);
    const mixed = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        n("decision", "Use the lattice scheme", { ref: "d", status: "moot after owner call" }),
        n("claim", "Lattices are cheap", { ref: "c" }),
        n("file", "src/lonely.ts"),
      ],
      edges: [
        { type: "mentions", from: "d", to: base.nodeIds[0], provenance: source },
        { type: "supports", from: "c", to: "d", provenance: source },
      ],
    });
    expect(mixed.status).toBe("applied");
    expect(mixed.warnings.map((x) => x.code).sort()).toEqual(["STATUS_UNKNOWN", "WEAK_RELATION"]);
    const status = await f.service.getContributionStatus(
      f.principal,
      f.project,
      mixed.contributionId,
    );
    expect(status.warnings).toEqual(mixed.warnings);
    const revised = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        { nodeId: base.nodeIds[1], expectedRevision: 1, status: "bogus", provenance: source },
      ],
    });
    expect(revised.status).toBe("applied");
    expect(revised.warnings).toMatchObject([
      { code: "STATUS_UNKNOWN", field: "revisions", item: 0 },
    ]);
    expect(mixed.warnings.find((x) => x.code === "WEAK_RELATION")).toMatchObject({
      field: "edges",
      item: 0,
    });
    // An edge revision that turns a knowledge link into "mentions" is flagged too.
    const supports = mixed.edgeIds[1] ?? "";
    const weakened = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      edgeRevisions: [
        {
          edgeId: supports,
          expectedRevision: 1,
          type: "mentions",
          from: mixed.nodeIds[1],
          to: mixed.nodeIds[0],
          provenance: source,
        },
      ],
    });
    expect(weakened.warnings).toMatchObject([
      { code: "WEAK_RELATION", field: "edgeRevisions", item: 0 },
    ]);
    const ok = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [n("task", "Linked fine", { ref: "t", status: "todo" })],
      edges: [{ type: "implements", from: "t", to: base.nodeIds[0], provenance: source }],
    });
    expect(ok.warnings).toEqual([]);
  });
});

describe("graph_health", () => {
  it("reports orphans, active handoffs, unknown and stale statuses with bounded examples", async () => {
    const f = await fixture();
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        n("task", "Linked task", { ref: "a", status: "todo" }),
        n("requirement", "Linked req", { ref: "b" }),
        n("claim", "Loose claim one"),
        n("claim", "Another stray observation"),
        n("status_update", "Status now", { status: "open" }),
        n("handoff_note", "Handoff now", { status: "open" }),
        n("open_issue", "Weird status issue", { status: "moot after owner decision" }),
      ],
      edges: [{ type: "implements", from: "a", to: "b", provenance: source }],
    });
    expect(r.status).toBe("applied");
    const h = await f.health.health(f.principal, f.project);
    expect(h.revision).toBe(r.graphRevision);
    expect(h.orphans.count).toBe(5);
    expect(h.orphans.examples).toHaveLength(5);
    // One active status_update and one active handoff_note is the normal state: nothing extra.
    expect(h.activeHandoffs.count).toBe(0);
    expect(h.unknownStatus).toMatchObject({
      count: 1,
      examples: [{ type: "open_issue", status: "moot after owner decision" }],
    });
    expect(h.staleOpen.count).toBe(0);
    const stale = await f.health.health(
      f.principal,
      f.project,
      new Date(Date.now() + 10 * 86_400_000),
    );
    expect(stale.staleOpen).toMatchObject({ count: 1, examples: [{ title: "Linked task" }] });
  });
});

describe("MCP guidance surface", () => {
  it("exposes concise instructions, graph_guide, graph_health, prompts and warnings", async () => {
    const f = await fixture();
    const secret = randomBytes(48);
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const client = new Client({ name: "integration", version: "1" });
    try {
      await client.connect(
        new StreamableHTTPClientTransport(new URL(url + "/mcp"), {
          requestInit: { headers: { authorization: `Bearer ${f.pat.token}` } },
        }),
      );
      const instructions = client.getInstructions() ?? "";
      expect(instructions.length).toBeLessThanOrEqual(1300);
      expect(instructions).toContain("graph_guide");
      expect(instructions).toContain("graph_health");
      expect(instructions).toContain("one claim per independently useful finding");
      const names = (await client.listTools()).tools.map((t) => t.name);
      expect(names).toEqual(expect.arrayContaining(["graph_guide", "graph_health"]));
      const guideResult = await client.callTool({ name: "graph_guide", arguments: {} });
      expect(
        (data(guideResult) as { statusVocabulary: Record<string, string[]> }).statusVocabulary.task,
      ).toContain("doing");
      const prompts = (await client.listPrompts()).prompts.map((p) => p.name);
      expect(prompts).toEqual(expect.arrayContaining(["orient", "record"]));
      const record = await client.getPrompt({
        name: "record",
        arguments: { project_id: f.project, kind: "status" },
      });
      expect(JSON.stringify(record.messages)).toContain("supersedes");
      const research = await client.getPrompt({
        name: "record",
        arguments: { project_id: f.project, kind: "research" },
      });
      expect(JSON.stringify(research.messages)).toContain(
        "one `claim` per independently useful finding",
      );
      const orient = await client.getPrompt({
        name: "orient",
        arguments: { project_id: f.project, topic: "contribution" },
      });
      expect(JSON.stringify(orient.messages)).toContain("query_graph");
      expect(JSON.stringify(orient.messages)).toContain(
        "fetch relevant findings with get_graph_node",
      );
      const submit = await client.callTool({
        name: "submit_contribution",
        arguments: {
          project_id: f.project,
          contribution: { contributionId: newId(), nodes: [n("claim", "An orphan claim")] },
        },
      });
      expect((data(submit) as { warnings: { code: string }[] }).warnings[0]?.code).toBe(
        "ORPHAN_NODE",
      );
      const health = await client.callTool({
        name: "graph_health",
        arguments: { project_id: f.project },
      });
      expect((data(health) as { orphans: { count: number } }).orphans.count).toBe(1);
    } finally {
      await client.close();
      await new Promise((r) => server.close(r));
    }
  });
});
