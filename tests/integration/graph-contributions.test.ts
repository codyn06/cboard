/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs are asserted from successful fixture contributions. */
import { randomBytes } from "node:crypto";
import { request } from "node:http";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader, renderView } from "@cboard/graph";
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
const source = [{ kind: "url" as const, ref: "https://example.org/requirements" }];
const node = (title: string) => ({
  type: "claim",
  title,
  body: "Submitted text: α **unchanged**",
  provenance: source,
});
async function fixture(scopes = ["graph:read", "graph:contribute", "graph:context"]) {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'graph test','public',$2)", [project, user]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'test')", [agent, user]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    agent,
    project,
    user,
    scopes,
  ]);
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(w.runtimePool);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  return {
    project,
    user,
    principal,
    pat,
    access,
    service: new ContributionService(w.runtimePool, access),
    reader: new GraphReader(w.runtimePool, access),
  };
}
describe("production graph contributions and MCP", () => {
  it("applies exact content atomically, records provenance/revisions and replays without revision changes", async () => {
    const f = await fixture();
    const raw = {
      contributionId: newId(),
      nodes: [
        {
          ...node("A distinct observed claim"),
          aliases: ["Alias one"],
          properties: { nested: { value: 42 } },
        },
      ],
    };
    const first = await f.service.submitContribution(f.principal, f.project, raw);
    expect(first.status).toBe("applied");
    const saved = await f.reader.getNode(f.principal, f.project, first.nodeIds[0]!);
    expect(saved.node.body).toBe(raw.nodes[0]!.body);
    expect(saved.node.aliases).toEqual(["Alias one"]);
    expect(saved.node.properties).toEqual({ nested: { value: 42 } });
    expect(saved.node.provenance).toEqual(source);
    expect(await f.service.submitContribution(f.principal, f.project, raw)).toEqual(first);
    const reused = await f.service.submitContribution(f.principal, f.project, {
      ...raw,
      summary: "different",
    });
    expect(reused.conflicts[0]?.code).toBe("IDEMPOTENCY_KEY_REUSED");
  });
  it("rejects duplicate aliases/probable titles and whole mixed batches", async () => {
    const f = await fixture();
    await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [{ ...node("Atomic graph contribution requirements"), aliases: ["exact alternate"] }],
    });
    const receipt = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Novel acceptable content"), node("  EXACT alternate  ")],
    });
    expect(receipt.status).toBe("returned");
    expect(receipt.nodeIds).toEqual([]);
    expect((await f.reader.queryGraph(f.principal, f.project, {})).nodes).toHaveLength(1);
    const near = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Atomic graph contribution requirement")],
    });
    expect(near.conflicts.some((c) => c.code === "DUPLICATE_ENTITY")).toBe(true);
  });
  it("rejects stale revisions, invalid scoped amendments and oversize batches with no partial writes", async () => {
    const f = await fixture();
    const initial = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Versioned hypothesis result")],
    });
    const id = initial.nodeIds[0]!;
    const accepted = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [{ nodeId: id, expectedRevision: 1, body: "fresh body", provenance: source }],
    });
    expect(accepted.status).toBe("applied");
    const stale = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Must not be written")],
      revisions: [{ nodeId: id, expectedRevision: 1, body: "stale body", provenance: source }],
    });
    expect(stale.status).toBe("returned");
    const invalid = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      edges: [{ type: "amends", from: id, to: id, provenance: source }],
    });
    expect(invalid.status).toBe("returned");
    const large = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: Array.from({ length: 201 }, (_, i) => node(`Unaccepted huge ${String(i)}`)),
    });
    expect(large.status).toBe("returned");
    expect((await f.reader.queryGraph(f.principal, f.project, {})).nodes).toHaveLength(1);
    expect((await f.reader.getNode(f.principal, f.project, id)).node.body).toBe("fresh body");
  });
  it("keeps contradictory claims and validates typed tests and scoped amendments", async () => {
    const f = await fixture();
    const accepted = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Positive observation"), ref: "a" },
        { ...node("Negative observation"), ref: "b" },
        { ...node("Acceptance obligation"), type: "acceptance_criterion", ref: "ac" },
        { ...node("Task deliverable"), type: "task", ref: "task" },
        { ...node("Older decision"), type: "decision", ref: "old" },
        { ...node("Newer decision"), type: "decision", ref: "new" },
      ],
      edges: [
        { type: "contradicts", from: "a", to: "b", provenance: source },
        { type: "tests", from: "ac", to: "task", provenance: source },
        {
          type: "amends",
          from: "new",
          to: "old",
          properties: { scope: "source boards", rationale: "optional for agents" },
          provenance: source,
        },
      ],
    });
    expect(accepted.status).toBe("applied");
    const graph = await f.reader.queryGraph(f.principal, f.project, {});
    expect(graph.nodes).toHaveLength(6);
    expect(graph.edges.map((e) => e.type)).toContain("contradicts");
    const view = await renderView(f.reader, f.principal, f.project, "prd");
    expect(view.markdown).toContain("source boards");
  });
  it("retains withdrawn revisions, requires reason, and hides them from normal reads", async () => {
    const f = await fixture();
    const receipt = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Withdraw this observation")],
    });
    const id = receipt.nodeIds[0]!;
    const missing = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [{ nodeId: id, expectedRevision: 1, lifecycle: "withdrawn", provenance: source }],
    });
    expect(missing.status).toBe("returned");
    const withdrawn = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: id,
          expectedRevision: 1,
          lifecycle: "withdrawn",
          reason: "Replaced by a corrected source",
          provenance: source,
        },
      ],
    });
    expect(withdrawn.status).toBe("applied");
    expect((await f.reader.queryGraph(f.principal, f.project, {})).nodes).toHaveLength(0);
    expect(
      (await f.reader.queryGraph(f.principal, f.project, { includeInactive: true })).nodes,
    ).toHaveLength(1);
    expect(
      (
        await w.owner.query<{ n: number }>(
          "SELECT count(*)::int AS n FROM graph_nodes WHERE project_id=$1",
          [f.project],
        )
      ).rows[0]?.n,
    ).toBe(2);
  });
  it("rechecks revoked tokens before idempotent replay and denies humans/anonymous", async () => {
    const f = await fixture();
    const raw = { contributionId: newId(), nodes: [node("Revocation example")] };
    await f.service.submitContribution(f.principal, f.project, raw);
    await w.owner.query("UPDATE access_tokens SET revoked_at=now() WHERE id=$1", [f.pat.tokenId]);
    await expect(f.service.submitContribution(f.principal, f.project, raw)).rejects.toMatchObject({
      status: 401,
    });
    await expect(
      f.service.submitContribution({ kind: "human", id: f.user }, f.project, raw),
    ).rejects.toMatchObject({ status: 403 });
    await expect(
      f.service.submitContribution({ kind: "anonymous" }, f.project, raw),
    ).rejects.toMatchObject({ status: 403 });
  });
  it("restricts extractor grants to project context and preserves private source visibility", async () => {
    const f = await fixture(["graph:read", "graph:context"]);
    const invalid = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Outside extractor scope")],
    });
    expect(invalid.status).toBe("returned");
    const privateSource = [
      {
        kind: "repo",
        repo: "test repository",
        commit: "a".repeat(40),
        path: "src/a.ts",
        startLine: 1,
        endLine: 2,
      },
    ];
    const context = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Repository file"), ref: "a", type: "file", provenance: privateSource },
        {
          ...node("Unrelated helper module source"),
          ref: "b",
          type: "file",
          provenance: privateSource,
        },
      ],
      edges: [
        {
          type: "imports",
          from: "a",
          to: "b",
          provenance: privateSource,
          properties: { contextNamespace: "test-context" },
        },
      ],
    });
    expect(context.status).toBe("applied");
    expect((await f.reader.queryGraph({ kind: "anonymous" }, f.project, {})).nodes).toHaveLength(0);
    expect((await f.reader.queryGraph(f.principal, f.project, {})).nodes).toHaveLength(2);
    expect(
      (await f.reader.queryEdges({ kind: "anonymous" }, f.project, "test-context")).edges,
    ).toHaveLength(0);
    expect((await f.reader.queryEdges(f.principal, f.project, "test-context")).edges).toHaveLength(
      1,
    );
  });
  it("serializes simultaneous duplicates so only one contribution applies", async () => {
    const f = await fixture();
    const results = await Promise.all(
      [1, 2].map(() =>
        f.service.submitContribution(f.principal, f.project, {
          contributionId: newId(),
          nodes: [node("Concurrent unique observation")],
        }),
      ),
    );
    expect(results.filter((r) => r.status === "applied")).toHaveLength(1);
    expect(results.filter((r) => r.status === "returned")).toHaveLength(1);
  });
  it("connects real stateless MCP, returns valid untrusted JSON, rejects malformed auth/host, and refuses human HTTP writes", async () => {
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
      const tools = await client.listTools();
      expect(tools.tools.map((t) => t.name)).toContain("graph_changed_since");
      expect(tools.tools.map((t) => t.name)).toContain("read_human_board");
      expect(tools.tools.some((t) => /write_human|apply_human/.test(t.name))).toBe(false);
      const r = await client.callTool({
        name: "query_graph",
        arguments: { project_id: f.project },
      });
      expect(r.isError).not.toBe(true);
      const content = r.content.find((c) => c.type === "text");
      expect(content?.type).toBe("text");
      if (content?.type === "text")
        expect(JSON.parse(content.text)).toMatchObject({ untrusted: true });
      expect(
        (await fetch(url + "/v1/graph/projects", { headers: { authorization: "garbage" } })).status,
      ).toBe(401);
      const badHost = await new Promise<number | undefined>((resolve, reject) => {
        const req = request(
          url + "/v1/graph/projects",
          { headers: { host: "evil.example" } },
          (res) => {
            res.resume();
            resolve(res.statusCode);
          },
        );
        req.once("error", reject);
        req.end();
      });
      expect(badHost).toBe(403);
      expect(
        (
          await fetch(url + `/v1/graph/projects/${f.project}/contributions`, {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ contributionId: newId(), nodes: [node("Anonymous forbidden")] }),
          })
        ).status,
      ).toBe(403);
    } finally {
      await client.close();
      server.closeAllConnections();
      await new Promise<void>((r) =>
        server.close(() => {
          r();
        }),
      );
    }
  });
  it("checks duplicate identities in the final revised state and normalizes stored Unicode", async () => {
    const f = await fixture();
    const initial = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        node("First distinct explanation"),
        node("Second unrelated observation"),
        node("Ｆｕｌｌｗｉｄｔｈ"),
      ],
    });
    const collision = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: initial.nodeIds.slice(0, 2).map((nodeId) => ({
        nodeId,
        expectedRevision: 1,
        title: "The same final identity",
        provenance: source,
      })),
    });
    expect(collision.status).toBe("returned");
    const unicode = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Fullwidth")],
    });
    expect(unicode.status).toBe("returned");
    const bad = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      edges: [
        { type: "references", from: "-".repeat(36), to: initial.nodeIds[0], provenance: source },
      ],
    });
    expect(bad.status).toBe("returned");
    const redirect = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: initial.nodeIds[0]!,
          expectedRevision: 1,
          mergedInto: initial.nodeIds[1],
          provenance: source,
        },
      ],
    });
    expect(redirect.status).toBe("returned");
  });
  it("continues a bounded neighbourhood and sends lifecycle removal markers", async () => {
    const f = await fixture();
    const initial = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Traversal root"), ref: "root" },
        { ...node("Traversal branch alpha"), ref: "a" },
        { ...node("Separate leaf omega"), ref: "b" },
        { ...node("Fourth independent leaf"), ref: "c" },
      ],
      edges: [
        { type: "references", from: "root", to: "a", provenance: source },
        { type: "references", from: "root", to: "b", provenance: source },
        { type: "references", from: "root", to: "c", provenance: source },
      ],
    });
    expect(initial.status).toBe("applied");
    const first = await f.reader.queryGraph(f.principal, f.project, {
      nodeId: initial.nodeIds[0]!,
      depth: 2,
      limit: 2,
    });
    expect(first.truncated).toBe(true);
    const next = await f.reader.queryGraph(f.principal, f.project, {
      nodeId: initial.nodeIds[0]!,
      depth: 2,
      limit: 2,
      ...(first.nextCursor ? { cursor: first.nextCursor } : {}),
    });
    expect(new Set([...first.nodes, ...next.nodes].map((n) => n.id)).size).toBe(4);
    const searchFirst = await f.reader.queryGraph(f.principal, f.project, {
      text: "Traversal root",
      depth: 2,
      limit: 2,
    });
    const searchNext = await f.reader.queryGraph(f.principal, f.project, {
      text: "Traversal root",
      depth: 2,
      limit: 2,
      ...(searchFirst.nextCursor ? { cursor: searchFirst.nextCursor } : {}),
    });
    expect(new Set([...searchFirst.nodes, ...searchNext.nodes].map((n) => n.id)).size).toBe(4);
    const withdrawal = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: initial.nodeIds[1],
          expectedRevision: 1,
          lifecycle: "withdrawn",
          reason: "No longer current",
          provenance: source,
        },
      ],
      edgeRevisions: [
        {
          edgeId: initial.edgeIds[0],
          expectedRevision: 1,
          lifecycle: "withdrawn",
          reason: "Removed supporting edge",
          provenance: source,
        },
      ],
    });
    expect(withdrawal.status).toBe("applied");
    const changes = await f.reader.changedSince(f.principal, f.project, initial.graphRevision);
    expect(changes.changes.filter((c) => c.lifecycle === "withdrawn")).toHaveLength(2);
    const reviseWithdrawn = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      edgeRevisions: [
        {
          edgeId: initial.edgeIds[0],
          expectedRevision: 2,
          properties: { note: "retained" },
          provenance: source,
        },
      ],
    });
    expect(reviseWithdrawn.status).toBe("applied");
  });
  it("validates merges against final targets and preserves redirected relationship revisions", async () => {
    const f = await fixture();
    const initial = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("A retained upstream finding"), ref: "a" },
        { ...node("Consolidated downstream conclusion"), ref: "b" },
        { ...node("Independent cited observation"), ref: "c" },
      ],
      edges: [{ type: "references", from: "a", to: "c", provenance: source }],
    });
    expect(initial.status).toBe("applied");
    const a = initial.nodeIds[0]!,
      b = initial.nodeIds[1]!,
      c = initial.nodeIds[2]!,
      edge = initial.edgeIds[0]!;
    const merge = {
      nodeId: a,
      expectedRevision: 1,
      lifecycle: "merged_into",
      mergedInto: b,
      provenance: source,
    };
    const withdrawal = {
      nodeId: b,
      expectedRevision: 1,
      lifecycle: "withdrawn",
      reason: "Invalid same-batch target",
      provenance: source,
    };
    for (const revisions of [
      [merge, withdrawal],
      [withdrawal, merge],
    ])
      expect(
        (
          await f.service.submitContribution(f.principal, f.project, {
            contributionId: newId(),
            revisions,
            edgeRevisions: [
              { edgeId: edge, expectedRevision: 1, from: b, to: c, provenance: source },
            ],
          })
        ).status,
      ).toBe("returned");
    const lost = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [merge],
      edgeRevisions: [
        {
          edgeId: edge,
          expectedRevision: 1,
          from: b,
          to: c,
          lifecycle: "withdrawn",
          reason: "Must not discard during merge",
          provenance: source,
        },
      ],
    });
    expect(lost.status).toBe("returned");
    const applied = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [merge],
      edgeRevisions: [{ edgeId: edge, expectedRevision: 1, from: b, to: c, provenance: source }],
    });
    expect(applied.status).toBe("applied");
    expect(
      (await f.reader.getNode(f.principal, f.project, a, undefined, true)).node.mergedInto,
    ).toBe(b);
    expect(
      (
        await w.owner.query<{ n: number }>(
          "SELECT count(*)::int n FROM graph_nodes WHERE project_id=$1",
          [f.project],
        )
      ).rows[0]?.n,
    ).toBe(4);
    await expect(
      w.runtimePool.query("DELETE FROM graph_nodes WHERE project_id=$1", [f.project]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.owner.query("UPDATE graph_nodes SET body='bad' WHERE project_id=$1", [f.project]),
    ).rejects.toMatchObject({ code: "23000" });
  });
});
