import pg from "pg";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { World } from "./harness.js";

let w: World;
let reader: GraphReader;
let service: ContributionService;
let principal: Awaited<ReturnType<AccessService["authenticate"]>>;
const project = newId();
let node: string, page: string, edge: string;
const provenance = [{ kind: "url", ref: "https://example.org/columns" }];

beforeAll(async () => {
  w = await World.create();
  const user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'column fixture','public',$2)", [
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
  principal = await access.authenticate(`Bearer ${pat.token}`);
  service = new ContributionService(w.runtimePool, access);
  reader = new GraphReader(w.runtimePool, access);
  const result = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [{ type: "claim", title: "Pelicans migrate", body: "Seasonal migration", provenance }],
  });
  expect(result.status).toBe("applied");
  node = result.nodeIds[0] ?? "";
  const document = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      {
        ref: "page",
        type: "document_page",
        title: "Overview",
        body: `Migration [[cite:${node}]]`,
        properties: { document: "prd", order: 1, overview: true },
        provenance,
      },
    ],
    edges: [{ type: "derived_from", from: "page", to: node, provenance }],
  });
  expect(document.status).toBe("applied");
  page = document.nodeIds[0] ?? "";
  edge = document.edgeIds[0] ?? "";
});

afterAll(async () => {
  await w.close();
});

describe("node reads omit the stored search vector from raw pg rows", () => {
  const reads = {
    "ranked text search": async () => {
      expect(
        (await reader.queryGraph(principal, project, { text: "Pelicans" })).nodes,
      ).toHaveLength(1);
    },
    "plain filter": async () => {
      expect(
        (await reader.queryGraph(principal, project, { types: ["claim"] })).nodes,
      ).toHaveLength(1);
    },
    "neighbourhood traversal": async () => {
      expect(
        (await reader.queryGraph(principal, project, { nodeId: node, depth: 1 })).nodes.length,
      ).toBeGreaterThan(0);
    },
    "single node": async () => {
      expect((await reader.getNode(principal, project, node)).node.id).toBe(node);
    },
    "document pages and citations": async () => {
      expect((await reader.documentPage(principal, project, "prd", page)).citations).toHaveLength(
        1,
      );
    },
    "type view": async () => {
      expect((await reader.viewPage(principal, project, ["claim"])).nodes).toHaveLength(1);
    },
    "since filter": async () => {
      expect((await reader.queryGraph(principal, project, { since: 0 })).nodes).toHaveLength(1);
    },
    "changed since": async () => {
      expect((await reader.changedSince(principal, project, 0)).changes.length).toBeGreaterThan(0);
    },
    activity: async () => {
      expect((await reader.activity(principal, project)).items.length).toBeGreaterThan(0);
    },
    "contribution revision current node": async () => {
      const result = await service.submitContribution(principal, project, {
        contributionId: newId(),
        revisions: [{ nodeId: node, expectedRevision: 1, body: "Updated migration", provenance }],
      });
      expect(result.status).toBe("applied");
    },
    "contribution edge revision endpoints": async () => {
      const result = await service.submitContribution(principal, project, {
        contributionId: newId(),
        edgeRevisions: [
          { edgeId: edge, expectedRevision: 1, properties: { reviewed: true }, provenance },
        ],
      });
      expect(result.status).toBe("applied");
    },
  };
  it.each(Object.entries(reads))("%s", async (_name, read) => {
    const query = vi.spyOn(pg.Client.prototype, "query");
    try {
      await read();
      let count = 0;
      for (const call of query.mock.results) {
        const result = (await call.value) as pg.QueryResult | undefined;
        if (!result) continue;
        for (const row of result.rows as Record<string, unknown>[]) {
          expect(row).not.toHaveProperty("search");
          count++;
        }
      }
      expect(count).toBeGreaterThan(0);
    } finally {
      query.mockRestore();
    }
  });
});
