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
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World, setupUrls } from "./harness.js";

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
  it("returns retryable graph read timeouts over HTTP and MCP, then serves the same reads", async () => {
    const f = await fixture();
    const receipt = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Readable after a statement timeout")],
    });
    expect(receipt.status).toBe("applied");
    const sessionSecret = randomBytes(48);
    const server = createServer({
      db: w.db,
      sessionSecret,
      handler: createGraphHandler({ pool: w.runtimePool, sessionSecret }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const client = new Client({ name: "integration", version: "1" });
    const headers = { authorization: `Bearer ${f.pat.token}` };
    const httpRead = () => fetch(`${url}/v1/graph/projects/${f.project}/query`, { headers });
    const mcpRead = () =>
      client.callTool({ name: "query_graph", arguments: { project_id: f.project } });
    const lock = await w.owner.connect();
    try {
      await client.connect(
        new StreamableHTTPClientTransport(new URL(url + "/mcp"), {
          requestInit: { headers },
        }),
      );

      await lock.query("BEGIN");
      await lock.query("LOCK TABLE graph_nodes IN ACCESS EXCLUSIVE MODE");
      const httpTimeout = await httpRead();
      await lock.query("ROLLBACK");
      expect(httpTimeout.status).toBe(503);
      expect(await httpTimeout.json()).toEqual({
        error: {
          code: "TIMEOUT",
          message: "Graph read timed out. Retry the request.",
          retryable: true,
        },
      });
      const httpSuccess = await httpRead();
      expect(httpSuccess.status).toBe(200);
      expect(await httpSuccess.json()).toMatchObject({ nodes: [{ id: receipt.nodeIds[0] }] });

      await lock.query("BEGIN");
      await lock.query("LOCK TABLE graph_edges IN ACCESS EXCLUSIVE MODE");
      const mcpTimeout = await mcpRead();
      await lock.query("ROLLBACK");
      expect(mcpTimeout.isError).toBe(true);
      const failure = mcpTimeout.content[0];
      expect(failure?.type === "text" && JSON.parse(failure.text)).toEqual({
        code: "TIMEOUT",
        message: "Graph read timed out. Retry the request.",
        retryable: true,
      });
      const mcpSuccess = await mcpRead();
      expect(mcpSuccess.isError).not.toBe(true);
      const success = mcpSuccess.content[0];
      expect(success?.type === "text" && JSON.parse(success.text)).toMatchObject({
        untrusted: true,
        data: { nodes: [{ id: receipt.nodeIds[0] }] },
      });
    } finally {
      await lock.query("ROLLBACK").finally(() => {
        lock.release();
      });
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

/**
 * Acceptance row 8: the checker never alters supplied content. Seeded random valid
 * contributions (no extra dependency); each applied record must read back equal to what was
 * submitted apart from server-assigned IDs and metadata. Text deliberately includes
 * non-NFC, fullwidth and Markdown so normalization used for duplicate checks cannot leak
 * into stored content. Failures print the seed.
 */
describe("acceptance row 8: applied records equal submitted ones", () => {
  const rng = (seed: number) => () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const NODE_TYPES = ["claim", "idea", "requirement", "question", "decision", "risk"] as const;
  const EDGE_TYPES = ["supports", "qualifies", "mentions", "references", "contradicts"] as const;
  const PIECES = ["é", "Ｆｕｌｌ", "**bold**", "  spaced  ", "α", "日本", "\n", "-", "Ω"];
  function gen(seed: number) {
    const r = rng(seed);
    const pick = <T>(xs: readonly T[]): T => xs[Math.floor(r() * xs.length)]!;
    const word = () =>
      Array.from({ length: 4 + Math.floor(r() * 6) }, () =>
        String.fromCharCode(97 + Math.floor(r() * 26)),
      ).join("");
    // Distinct random words keep titles far below the probable-duplicate threshold.
    const title = () =>
      Array.from({ length: 3 + Math.floor(r() * 3) }, word).join(" ") +
      (r() < 0.5 ? " " + pick(PIECES).trim() : "");
    const text = () =>
      Array.from({ length: Math.floor(r() * 8) }, () => (r() < 0.4 ? pick(PIECES) : word())).join(
        " ",
      );
    const value = (depth: number): unknown => {
      const k = r();
      if (depth > 1 || k < 0.25) return Math.floor(r() * 2000) - 1000;
      if (k < 0.45) return text();
      if (k < 0.55) return r() < 0.5;
      if (k < 0.6) return null;
      if (k < 0.8) return Array.from({ length: Math.floor(r() * 3) }, () => value(depth + 1));
      return Object.fromEntries(
        Array.from({ length: Math.floor(r() * 3) }, () => [word(), value(depth + 1)]),
      );
    };
    const provenance = () =>
      r() < 0.5
        ? [{ kind: "url" as const, ref: `https://example.org/${word()}/${word()}` }]
        : [
            {
              kind: "repo" as const,
              repo: "property-fixture",
              commit: Array.from(
                { length: 40 },
                () => "0123456789abcdef"[Math.floor(r() * 16)],
              ).join(""),
              path: `src/${word()}.ts`,
              startLine: 1 + Math.floor(r() * 50),
              endLine: 60 + Math.floor(r() * 50),
            },
          ];
    const nodes = Array.from({ length: 1 + Math.floor(r() * 4) }, (_, i) => ({
      ref: `n${String(i)}`,
      type: pick(NODE_TYPES),
      title: title(),
      body: text(),
      aliases: r() < 0.3 ? [title()] : [],
      properties: Object.fromEntries(
        Array.from({ length: Math.floor(r() * 3) }, () => [word(), value(0)]),
      ),
      derivation: pick(["extracted", "inferred", "ambiguous"] as const),
      provenance: provenance(),
    }));
    const pairs = nodes.flatMap((a) => nodes.filter((b) => b !== a).map((b) => [a.ref, b.ref]));
    const edges = pairs
      .filter(() => r() < 0.4)
      .map(([from, to]) => ({
        type: pick(EDGE_TYPES),
        from: from!,
        to: to!,
        properties: r() < 0.5 ? { note: text() } : {},
        derivation: pick(["extracted", "inferred", "ambiguous"] as const),
        provenance: provenance(),
      }));
    return { contributionId: newId(), nodes, edges };
  }

  it("holds for 30 seeded random contributions", async () => {
    for (let seed = 1; seed <= 30; seed++) {
      const f = await fixture();
      const input = gen(seed);
      const receipt = await f.service.submitContribution(f.principal, f.project, input);
      expect(receipt.status, `seed ${String(seed)}: ${JSON.stringify(receipt.conflicts)}`).toBe(
        "applied",
      );
      const ids = new Map(input.nodes.map((n, i) => [n.ref, receipt.nodeIds[i]!]));
      const stored = new Map<string, Awaited<ReturnType<typeof f.reader.getNode>>>();
      for (const [i, submitted] of input.nodes.entries()) {
        const saved = await f.reader.getNode(f.principal, f.project, receipt.nodeIds[i]!);
        stored.set(submitted.ref, saved);
        const content: Partial<typeof submitted> = { ...submitted };
        delete content.ref;
        expect(
          {
            type: saved.node.type,
            title: saved.node.title,
            body: saved.node.body,
            aliases: saved.node.aliases,
            properties: saved.node.properties,
            derivation: saved.node.derivation,
            provenance: saved.node.provenance,
          },
          `seed ${String(seed)} node ${submitted.ref}`,
        ).toEqual(content);
      }
      const savedEdges = [...stored.values()].flatMap((s) => s.edges);
      for (const [i, submitted] of input.edges.entries()) {
        const saved = savedEdges.find((e) => e.id === receipt.edgeIds[i]);
        expect(
          saved && {
            type: saved.type,
            from: saved.from,
            to: saved.to,
            properties: saved.properties,
            derivation: saved.derivation,
            provenance: saved.provenance,
          },
          `seed ${String(seed)} edge ${String(i)}`,
        ).toEqual({ ...submitted, from: ids.get(submitted.from), to: ids.get(submitted.to) });
      }
    }
  });
});

describe("paged graph reads with incident edges", () => {
  it("keeps edges whose endpoints fall on different pages only when asked", async () => {
    const f = await fixture();
    const applied = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Paging alpha observation"), ref: "a" },
        { ...node("Paging bravo finding"), ref: "b" },
        { ...node("Paging charlie result"), ref: "c" },
      ],
      edges: [
        { type: "supports", from: "a", to: "b", provenance: source },
        { type: "qualifies", from: "b", to: "c", provenance: source },
      ],
    });
    expect(applied.status).toBe("applied");
    const pages = async (incidentEdges: boolean) => {
      const nodes = new Set<string>();
      const edges = new Set<string>();
      let cursor: string | undefined;
      do {
        const page = await f.reader.queryGraph(f.principal, f.project, {
          limit: 1,
          incidentEdges,
          ...(cursor ? { cursor } : {}),
        });
        for (const n of page.nodes) nodes.add(n.id);
        for (const e of page.edges) edges.add(e.id);
        cursor = page.nextCursor;
      } while (cursor);
      return { nodes, edges };
    };
    const plain = await pages(false);
    expect(plain.nodes.size).toBe(3);
    expect(plain.edges.size).toBe(0);
    const incident = await pages(true);
    expect(incident.nodes.size).toBe(3);
    expect([...incident.edges].sort()).toEqual([...applied.edgeIds].sort());
  });
  it("trims nodes before edges when a page with incident edges exceeds the byte budget", async () => {
    const f = await fixture();
    // Twelve near-limit bodies (about 96 KB) cannot fit one 74 KB page.
    const words = ["amber", "basil", "cedar", "delta", "ember", "fjord", "garnet", "harbor"];
    const nodes = Array.from({ length: 12 }, (_, i) => ({
      ref: `big-${String(i)}`,
      type: "claim",
      title: `Budget node ${newId()}`,
      body: Array.from({ length: 1300 }, (_, j) => words[(i + j) % words.length]).join(" "),
      provenance: source,
    }));
    const applied = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes,
      edges: nodes.slice(1).map((n, i) => ({
        type: "supports",
        from: nodes[i]?.ref ?? "",
        to: n.ref,
        provenance: source,
      })),
    });
    expect(applied.status).toBe("applied");
    const seen = new Set<string>();
    const edges = new Set<string>();
    let cursor: string | undefined;
    let pages = 0;
    do {
      const page = await f.reader.queryGraph(f.principal, f.project, {
        limit: 300,
        incidentEdges: true,
        ...(cursor ? { cursor } : {}),
      });
      pages++;
      for (const n of page.nodes) seen.add(n.id);
      for (const e of page.edges) edges.add(e.id);
      cursor = page.nextCursor;
    } while (cursor && pages < 20);
    expect(pages).toBeGreaterThan(1);
    expect(seen.size).toBe(12);
    expect([...edges].sort()).toEqual([...applied.edgeIds].sort());
  });
});

describe("contribution transactions after a client-side query timeout", () => {
  it("does not leave the project lock held by a timed-out connection", async () => {
    const f = await fixture();
    const { runtime } = setupUrls();
    // Two API instances: A gives up on statements quickly; B arrives after A failed.
    const poolA = new pg.Pool({ connectionString: runtime, max: 1, query_timeout: 300 });
    const poolB = new pg.Pool({ connectionString: runtime, max: 1, query_timeout: 3000 });
    const blocker = await w.owner.connect();
    try {
      await blocker.query("SELECT pg_advisory_lock(hashtextextended($1,0))", [f.project]);
      const a = new ContributionService(poolA, f.access);
      await expect(
        a.submitContribution(f.principal, f.project, {
          contributionId: newId(),
          nodes: [node("Submitted while the project was locked")],
        }),
      ).rejects.toThrow();
      await blocker.query("SELECT pg_advisory_unlock(hashtextextended($1,0))", [f.project]);
      const b = new ContributionService(poolB, f.access);
      const receipt = await b.submitContribution(f.principal, f.project, {
        contributionId: newId(),
        nodes: [node("Submitted after the lock was released")],
      });
      expect(receipt.status).toBe("applied");
    } finally {
      blocker.release();
      await Promise.all([poolA.end(), poolB.end()]);
    }
  });
});

describe("revisions that omit properties and aliases (#58)", () => {
  async function seeded() {
    const f = await fixture();
    const initial = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Revision source"), ref: "a", aliases: ["Kept alias"], properties: { k: 1 } },
        { ...node("Revision target"), ref: "b" },
      ],
      edges: [
        { type: "references", from: "a", to: "b", provenance: source, properties: { e: "kept" } },
      ],
    });
    expect(initial.status).toBe("applied");
    return { f, initial };
  }
  const edgeProps = async (f: Awaited<ReturnType<typeof fixture>>) =>
    (await f.reader.queryEdges(f.principal, f.project)).edges[0]!.properties;

  it("keeps node aliases and properties when a revision only changes the title", async () => {
    const { f, initial } = await seeded();
    const id = initial.nodeIds[0]!;
    const kept = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [{ nodeId: id, expectedRevision: 1, title: "Renamed only", provenance: source }],
    });
    expect(kept.status).toBe("applied");
    const n = (await f.reader.getNode(f.principal, f.project, id)).node;
    expect(n.title).toBe("Renamed only");
    expect(n.aliases).toEqual(["Kept alias"]);
    expect(n.properties).toEqual({ k: 1 });
  });

  it("keeps edge properties when an edge revision omits them", async () => {
    const { f, initial } = await seeded();
    const kept = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      edgeRevisions: [{ edgeId: initial.edgeIds[0]!, expectedRevision: 1, provenance: source }],
    });
    expect(kept.status).toBe("applied");
    expect(await edgeProps(f)).toEqual({ e: "kept" });
  });

  it("clears node and edge data on explicit empty values", async () => {
    const { f, initial } = await seeded();
    const id = initial.nodeIds[0]!;
    const cleared = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        { nodeId: id, expectedRevision: 1, aliases: [], properties: {}, provenance: source },
      ],
      edgeRevisions: [
        { edgeId: initial.edgeIds[0]!, expectedRevision: 1, properties: {}, provenance: source },
      ],
    });
    expect(cleared.status).toBe("applied");
    const n = (await f.reader.getNode(f.principal, f.project, id)).node;
    expect(n.aliases).toEqual([]);
    expect(n.properties).toEqual({});
    expect(await edgeProps(f)).toEqual({});
  });

  it.each(["contribution", "contribution_b64"] as const)(
    "keeps data through MCP submit_contribution %s",
    async (form) => {
      const { f, initial } = await seeded();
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
        const contribution = {
          contributionId: newId(),
          revisions: [
            {
              nodeId: initial.nodeIds[0],
              expectedRevision: 1,
              title: "Renamed via MCP",
              provenance: source,
            },
          ],
          edgeRevisions: [{ edgeId: initial.edgeIds[0], expectedRevision: 1, provenance: source }],
        };
        const r = await client.callTool({
          name: "submit_contribution",
          arguments: {
            project_id: f.project,
            ...(form === "contribution"
              ? { contribution }
              : { contribution_b64: Buffer.from(JSON.stringify(contribution)).toString("base64") }),
          },
        });
        expect(r.isError).not.toBe(true);
        const n = (await f.reader.getNode(f.principal, f.project, initial.nodeIds[0]!)).node;
        expect(n.title).toBe("Renamed via MCP");
        expect(n.aliases).toEqual(["Kept alias"]);
        expect(n.properties).toEqual({ k: 1 });
        expect(await edgeProps(f)).toEqual({ e: "kept" });
      } finally {
        await client.close();
        await new Promise((r) => server.close(r));
      }
    },
  );
});

describe("duplicate detection is set-based and unchanged", () => {
  const dup = (r: { conflicts: { code: string; message: string; item?: number }[] }) =>
    r.conflicts.filter((c) => c.code === "DUPLICATE_ENTITY");
  it("flags near-duplicate pairs inside one contribution at the later item", async () => {
    const f = await fixture();
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        node("Quarterly planning review of the ingestion pipeline"),
        node("Unrelated storage engine benchmark"),
        node("Quarterly planning review of the ingestion pipelines"),
      ],
    });
    expect(r.status).toBe("returned");
    expect(dup(r).map((c) => [c.message, c.item])).toEqual([
      ["Contribution contains duplicate entities.", 2],
      ["Final contribution state contains duplicate identities.", 2],
    ]);
  });
  it("ignores similar titles of different types", async () => {
    const f = await fixture();
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        node("Quarterly planning review of the ingestion pipeline"),
        { ...node("Quarterly planning review of the ingestion pipeline"), type: "question" },
      ],
    });
    expect(dup(r)).toEqual([]);
    expect(r.status).toBe("applied");
  });
  it("detects duplicates created by revisions (changed nodes)", async () => {
    const f = await fixture();
    const first = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Alpha ingestion retention policy"), node("Zeta rendering latency budget")],
    });
    const [a, b] = first.nodeIds as [string, string];
    // Against an existing head outside the contribution.
    const outside = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: b,
          expectedRevision: 1,
          title: "Alpha ingestion retention policy",
          provenance: source,
        },
      ],
    });
    expect(dup(outside).length).toBeGreaterThan(0);
    // Two revised nodes that collide with each other.
    const inside = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: a,
          expectedRevision: 1,
          title: "Shared merged title for both",
          provenance: source,
        },
        {
          nodeId: b,
          expectedRevision: 1,
          title: "Shared merged title for both",
          provenance: source,
        },
      ],
    });
    expect(dup(inside).map((c) => c.message)).toContain(
      "Final contribution state contains duplicate identities.",
    );
  });
  it("checks pairs inside a 50-node contribution in constant statements and probes each node once", async () => {
    const f = await fixture();
    const statements: string[] = [];
    const counting = Object.create(w.runtimePool) as typeof w.runtimePool;
    counting.connect = (async () => {
      const client = await w.runtimePool.connect();
      const query = client.query.bind(client) as (...a: unknown[]) => unknown;
      client.query = ((text: unknown, ...rest: unknown[]) => {
        const sql = typeof text === "string" ? text : ((text as { text?: string }).text ?? "");
        if (sql.includes("similarity(")) statements.push(sql);
        return query(text, ...rest);
      }) as typeof client.query;
      return client;
    }) as typeof w.runtimePool.connect;
    const service = new ContributionService(counting, f.access);
    const r = await service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: Array.from({ length: 50 }, (_, i) =>
        node(`Distinct topic ${String(i)} ${randomBytes(6).toString("hex")}`),
      ),
    });
    expect(r.status).toBe("applied");
    // Pair checks: new-node pairs + changed-node pairs (was 1225 + 1225 round trips).
    const pairs = statements.filter((s) => s.includes("WITH ORDINALITY"));
    expect(pairs.length).toBeGreaterThanOrEqual(1);
    expect(pairs.length).toBeLessThanOrEqual(2);
    // Existing-head probes stay one indexed LIMIT 1 query per node: a single set-based probe
    // exceeded the hosted statement timeout.
    expect(statements.length - pairs.length).toBe(50);
  });
  it("handles a lone UTF-16 surrogate exactly as before (fails later at the jsonb record, not in the probe)", async () => {
    const f = await fixture();
    const title = `Lone surrogate title ${String.fromCharCode(0xd800)} probe`;
    const queries: string[] = [];
    const spy = Object.create(w.runtimePool) as typeof w.runtimePool;
    spy.connect = (async () => {
      const client = await w.runtimePool.connect();
      const query = client.query.bind(client) as (...a: unknown[]) => unknown;
      client.query = ((text: unknown, ...rest: unknown[]) => {
        if (typeof text === "string" && text.includes("similarity(")) queries.push(text);
        return query(text, ...rest);
      }) as typeof client.query;
      return client;
    }) as typeof w.runtimePool.connect;
    // Same outcome on the pre-change code: the stored jsonb record rejects the lone surrogate.
    await expect(
      new ContributionService(spy, f.access).submitContribution(f.principal, f.project, {
        contributionId: newId(),
        nodes: [node(title)],
      }),
    ).rejects.toThrow("invalid input syntax for type json");
    // The probe itself ran (text arrays accept the surrogate) and did not raise.
    expect(queries.length).toBeGreaterThan(0);
  });
  it("matches an alias against an existing title or alias", async () => {
    const f = await fixture();
    await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [{ ...node("Canonical routing decision"), aliases: ["Routing alias handle"] }],
    });
    const byTitle = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [
        { ...node("Completely different words here"), aliases: ["canonical ROUTING decision"] },
      ],
    });
    expect(dup(byTitle).map((c) => c.item)).toEqual([0]);
    const byAlias = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("  routing alias handle ")],
    });
    expect(dup(byAlias).map((c) => c.item)).toEqual([0]);
  });
  it("does not flag a revision against its own head", async () => {
    const f = await fixture();
    const first = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [{ ...node("Self comparison subject"), aliases: ["self alias"] }],
    });
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      revisions: [
        {
          nodeId: first.nodeIds[0]!,
          expectedRevision: 1,
          title: "Self comparison subject",
          body: "edited body",
          provenance: source,
        },
      ],
    });
    expect(dup(r)).toEqual([]);
    expect(r.status).toBe("applied");
  });
  it("flags identical titles inside one contribution through the overlap path", async () => {
    const f = await fixture();
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Same exact title"), node("Same exact title")],
    });
    expect(dup(r).map((c) => [c.message, c.item])).toEqual([
      ["Contribution contains duplicate entities.", 1],
      ["Final contribution state contains duplicate identities.", 1],
    ]);
  });
  it("reports an item's other conflicts before its duplicate conflict", async () => {
    const f = await fixture();
    await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [node("Ordering target title")],
    });
    const r = await f.service.submitContribution(f.principal, f.project, {
      contributionId: newId(),
      nodes: [{ ...node("Ordering target title"), properties: { x: "y".repeat(9000) } }],
    });
    expect(r.conflicts.filter((c) => c.item === 0).map((c) => c.code)).toEqual([
      "SIZE_LIMIT",
      "DUPLICATE_ENTITY",
    ]);
  });
});
