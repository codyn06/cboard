import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, expect, it } from "vitest";
import { newId } from "@cboard/contracts";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService, GraphReader } from "@cboard/graph";
import { ContextApi, reconcile, type HeadStore, type Snapshot } from "@codyn06/cboard";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { startApi } from "./api-helpers.js";
import { World } from "./harness.js";
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});
it("syncs through real HTTP idempotently, revises per-commit edge provenance, and retains disappeared symbols", async () => {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId(),
    namespace = "code:integration";
  await w.owner.query("INSERT INTO projects VALUES($1,'Context integration','private',$2)", [
    project,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const api = new ContextApi(
    `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`,
    project,
    pat.token,
  );
  const provenance = (commit: string) => [
    {
      kind: "repo" as const,
      repo: "context fixture",
      commit: commit.repeat(40),
      path: "src/main.ts",
      startLine: 1,
      endLine: 4,
    },
  ];
  const snapshot = (commit: string): Snapshot => ({
    nodes: [
      {
        clientKey: "alpha",
        namespace,
        type: "symbol",
        title: "An independent alpha function",
        body: "function alpha(){}",
        properties: { longProperty: "one", a: { z: 1, b: 2 } },
        provenance: provenance(commit),
        derivation: "extracted",
      },
      {
        clientKey: "omega",
        namespace,
        type: "symbol",
        title: "The distant omega implementation",
        body: "function omega(){}",
        properties: {},
        provenance: provenance(commit),
        derivation: "extracted",
      },
    ],
    edges: [
      {
        type: "calls",
        from: "alpha",
        to: "omega",
        properties: { resolution: "fixture" },
        provenance: provenance(commit),
        derivation: "inferred",
      },
      {
        type: "calls",
        from: "alpha",
        to: "omega",
        properties: { resolution: "fixture" },
        provenance: [
          {
            kind: "repo",
            repo: "context fixture",
            commit: commit.repeat(40),
            path: "src/main.ts",
            startLine: 7,
            endLine: 9,
          },
        ],
        derivation: "inferred",
      },
    ],
  });
  try {
    const first = await reconcile(api, snapshot("a"), namespace);
    expect(first.contributions).toBe(2);
    expect((await reconcile(api, snapshot("a"), namespace)).contributions).toBe(0);
    const other = snapshot("a");
    other.nodes = other.nodes.map((n) => ({
      ...n,
      namespace: "code:unrelated",
      clientKey: "other-" + n.clientKey,
      title: "Unrelated " + n.clientKey + " " + newId(),
    }));
    other.edges = [];
    await reconcile(api, other, "code:unrelated");
    expect((await api.all({ namespace })).nodes).toHaveLength(2);
    // #145: a new commit alone does not revise unchanged nodes or edges.
    expect((await reconcile(api, snapshot("b"), namespace)).contributions).toBe(0);
    const heads = () =>
      w.owner.query<{ revision: number; locator: { commit: string } }>(
        `SELECT h.revision,p.locator FROM graph_edge_heads h JOIN graph_edge_provenance p USING(project_id,id,revision) WHERE h.project_id=$1 ORDER BY p.locator->>'startLine'`,
        [project],
      );
    expect((await heads()).rows[0]).toMatchObject({
      revision: 1,
      locator: { commit: "a".repeat(40) },
    });
    // A real change (moved line range) revises the edge and records the new commit.
    const moved = snapshot("b");
    for (const e of moved.edges) for (const p of e.provenance) p.endLine += 1;
    expect((await reconcile(api, moved, namespace)).contributions).toBe(1);
    const edge = (await heads()).rows[0];
    expect(edge?.revision).toBe(2);
    expect(edge?.locator.commit).toBe("b".repeat(40));
    const removed = snapshot("c");
    removed.nodes = removed.nodes.slice(0, 1);
    removed.edges = [];
    await reconcile(api, removed, namespace);
    const all = await api.all({ namespace, include_inactive: "true" });
    expect(all.nodes.find((n) => n.clientKey === "omega")?.lifecycle).toBe("superseded");
    expect((await reconcile(api, removed, namespace)).contributions).toBe(0);
    expect((await api.all({ namespace: "code:unrelated" })).nodes).toHaveLength(2);

    // #65: the encoded form needs exactly one of contribution / contribution_b64, and valid base64 JSON.
    const callSubmit = async (args: Record<string, unknown>) => {
      const response = await fetch(
        `http://127.0.0.1:${String((server.address() as AddressInfo).port)}/mcp`,
        {
          method: "POST",
          headers: {
            authorization: `Bearer ${pat.token}`,
            "content-type": "application/json",
            accept: "application/json, text/event-stream",
          },
          body: JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            method: "tools/call",
            params: { name: "submit_contribution", arguments: { project_id: project, ...args } },
          }),
        },
      );
      const reply = (await response.json()) as {
        result: { isError?: boolean; content: { text: string }[] };
      };
      return {
        isError: reply.result.isError === true,
        payload: JSON.parse(reply.result.content[0]?.text ?? "null") as { code?: string },
      };
    };
    const minimal = {
      contributionId: newId(),
      nodes: [
        {
          type: "idea",
          title: "Encoded " + newId(),
          provenance: [{ kind: "url", ref: "https://example.com/e" }],
        },
      ],
    };
    const encoded = Buffer.from(JSON.stringify(minimal)).toString("base64");
    expect(await callSubmit({})).toMatchObject({
      isError: true,
      payload: { code: "INVALID_REQUEST" },
    });
    expect(await callSubmit({ contribution: minimal, contribution_b64: encoded })).toMatchObject({
      isError: true,
      payload: { code: "INVALID_REQUEST" },
    });
    expect(await callSubmit({ contribution_b64: "not base64!" })).toMatchObject({
      isError: true,
      payload: { code: "INVALID_REQUEST" },
    });
    expect(
      await callSubmit({ contribution_b64: Buffer.from("{oops").toString("base64") }),
    ).toMatchObject({ isError: true, payload: { code: "INVALID_REQUEST" } });
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) =>
      server.close(() => {
        resolve();
      }),
    );
  }
});

it("applies and supersedes more than 200 relationships in ordered large batches", async () => {
  const project = newId();
  const user = newId();
  const agent = newId();
  const grant = newId();
  const namespace = "code:edge-scale";
  await w.owner.query("INSERT INTO projects VALUES($1,'Edge scale','private',$2)", [project, user]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const api = new ContextApi(
    `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`,
    project,
    pat.token,
  );
  const nodes: Snapshot["nodes"] = Array.from({ length: 15 }, () => {
    const key = newId();
    return {
      clientKey: key,
      namespace,
      type: "symbol",
      title: key,
      body: "",
      properties: {},
      provenance: [
        {
          kind: "repo",
          repo: "fixture",
          commit: "a".repeat(40),
          path: "a.ts",
          startLine: 1,
          endLine: 1,
        },
      ],
      derivation: "extracted",
    };
  });
  const edges: Snapshot["edges"] = nodes.flatMap((from) =>
    nodes
      .filter((to) => from !== to)
      .map((to) => ({
        type: "calls",
        from: from.clientKey,
        to: to.clientKey,
        provenance: from.provenance,
        derivation: "extracted",
        properties: {},
      })),
  );
  try {
    expect((await reconcile(api, { nodes, edges }, namespace)).contributions).toBe(3);
    expect((await api.allEdges(namespace)).edges).toHaveLength(210);
    expect((await reconcile(api, { nodes, edges }, namespace)).contributions).toBe(0);
    expect((await reconcile(api, { nodes, edges: [] }, namespace)).contributions).toBe(2);
    expect((await api.allEdges(namespace)).edges).toHaveLength(0);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => {
      server.close(() => {
        resolve();
      });
    });
  }
});

// Acceptance row 8d: repository-derived (Project context) nodes are private by default, even
// in a public project (product definition, section 4). Anonymous readers see none of them; a
// project member does.
it("keeps extracted nodes private in a public project", async () => {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId(),
    namespace = "code:public-project";
  await w.owner.query("INSERT INTO projects VALUES($1,'Public context','public',$2)", [
    project,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const api = new ContextApi(
    `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`,
    project,
    pat.token,
  );
  try {
    const result = await reconcile(
      api,
      {
        nodes: [
          {
            clientKey: "module",
            namespace,
            type: "module",
            title: "Public project internal module",
            body: "export const internal = 1;",
            properties: {},
            provenance: [
              {
                kind: "repo",
                repo: "public fixture",
                commit: "d".repeat(40),
                path: "src/internal.ts",
                startLine: 1,
                endLine: 1,
              },
            ],
            derivation: "extracted",
          },
        ],
        edges: [],
      },
      namespace,
    );
    expect(result.contributions).toBe(1);
    // Control: a non-repository node in the same project, so the anonymous read below proves
    // the filter rather than an anonymous read that returns nothing at all.
    const writer = newId(),
      writerGrant = newId();
    await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'writer')", [writer, user]);
    await w.owner.query(
      "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute'],NULL)",
      [writerGrant, writer, project, user],
    );
    const access = new AccessService(w.runtimePool);
    const writerPat = await issueAccessToken(w.owner, writerGrant, new Date(Date.now() + 3600000));
    const control = await new ContributionService(w.runtimePool, access).submitContribution(
      await access.authenticate(`Bearer ${writerPat.token}`),
      project,
      {
        contributionId: newId(),
        nodes: [
          {
            type: "claim",
            title: "A public research claim",
            public: true,
            provenance: [{ kind: "url", ref: "https://example.org/public" }],
          },
        ],
      },
    );
    expect(control.status).toBe("applied");
    const reader = new GraphReader(w.runtimePool, access);
    const member = await reader.queryGraph({ kind: "human", id: user }, project, {});
    expect(member.nodes.map((n) => n.title).sort()).toEqual([
      "A public research claim",
      "Public project internal module",
    ]);
    const extracted = member.nodes.find((n) => n.type === "module");
    const anonymous = await reader.queryGraph({ kind: "anonymous" }, project, {});
    expect(anonymous.nodes.map((n) => n.title)).toEqual(["A public research claim"]);
    await expect(
      reader.getNode({ kind: "anonymous" }, project, extracted?.id ?? ""),
    ).rejects.toMatchObject({ status: 404 });
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) =>
      server.close(() => {
        resolve();
      }),
    );
  }
});

// #77: a context sync pointed at a self-service project (`--project B`) lands only there.
// Both projects and their tokens are created through the session API, as a user would.
it("syncs into a created project without touching another project's graph", async () => {
  const sessionApi = await startApi(w);
  const user = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [user, `${user}@example.org`]);
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  try {
    const login = sessionApi.login(user);
    const projectWithToken = async (title: string) => {
      const created = await sessionApi.request("POST", "/v1/projects", { login, body: { title } });
      expect(created.status).toBe(201);
      const id = (created.json as { id: string }).id;
      const issued = await sessionApi.request("POST", `/v1/projects/${id}/tokens`, {
        login,
        body: { label: "extractor", scopes: ["graph:read", "graph:context"], days: 7 },
      });
      expect(issued.status).toBe(201);
      return { id, token: (issued.json as { token: string }).token };
    };
    const [a, b] = [await projectWithToken("Sync A"), await projectWithToken("Sync B")];
    const apiA = new ContextApi(base, a.id, a.token);
    const apiB = new ContextApi(base, b.id, b.token);
    const namespace = "code:self-service";
    const snapshot = (repo: string, names: string[]): Snapshot => ({
      nodes: names.map((name) => ({
        clientKey: name,
        namespace,
        type: "symbol",
        title: `${repo} ${name} ${newId()}`,
        body: `function ${name}(){}`,
        properties: {},
        provenance: [
          {
            kind: "repo" as const,
            repo,
            commit: "e".repeat(40),
            path: `src/${name}.ts`,
            startLine: 1,
            endLine: 1,
          },
        ],
        derivation: "extracted" as const,
      })),
      edges: [],
    });
    const syncedA = await reconcile(apiA, snapshot("repo-a", ["one", "two"]), namespace);
    expect(syncedA.contributions).toBeGreaterThan(0);
    expect((await apiA.all({ namespace })).nodes).toHaveLength(2);

    const syncedB = await reconcile(apiB, snapshot("repo-b", ["x", "y", "z"]), namespace);
    expect(syncedB.contributions).toBeGreaterThan(0);
    expect((await apiB.all({ namespace })).nodes).toHaveLength(3);
    expect((await apiA.all({ namespace })).nodes).toHaveLength(2);

    // Over HTTP, each project's token is refused on the other project.
    await expect(new ContextApi(base, a.id, b.token).all({ namespace })).rejects.toThrow();
    await expect(new ContextApi(base, b.id, a.token).all({ namespace })).rejects.toThrow();
    await expect(
      reconcile(new ContextApi(base, a.id, b.token), snapshot("repo-b", ["w"]), namespace),
    ).rejects.toThrow();
    expect((await apiA.all({ namespace })).nodes).toHaveLength(2);
  } finally {
    await sessionApi.close();
    server.closeAllConnections();
    await new Promise<void>((resolve) =>
      server.close(() => {
        resolve();
      }),
    );
  }
});

// #145: a cached sync reads only the heads that changed since the previous sync.
it("reads only changed heads with a head cache and matches an uncached sync", async () => {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId(),
    namespace = "code:heads";
  await w.owner.query("INSERT INTO projects VALUES($1,'Head cache','private',$2)", [project, user]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'extractor')", [agent, user]);
  await w.owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  const secret = randomBytes(48);
  const server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
  const data = new Map<string, string>();
  const store: HeadStore = { get: (k) => data.get(k), set: (k, v) => void data.set(k, v) };
  const cached = new ContextApi(base, project, pat.token, { heads: store });
  const plain = new ContextApi(base, project, pat.token);
  // Counts the rows each paged read returns.
  const reads = { nodes: 0, edges: 0 };
  const all = cached.all.bind(cached);
  cached.all = async (f) => {
    const r = await all(f);
    reads.nodes += r.nodes.length;
    return r;
  };
  const allEdges = cached.allEdges.bind(cached);
  cached.allEdges = async (ns, since) => {
    const r = await allEdges(ns, since);
    reads.edges += r.edges.length;
    return r;
  };
  const prov = [
    {
      kind: "repo" as const,
      repo: "heads",
      commit: "a".repeat(40),
      path: "a.ts",
      startLine: 1,
      endLine: 2,
    },
  ];
  const snapshot: Snapshot = {
    nodes: ["alpha", "beta", "omega"].map((key) => ({
      clientKey: key,
      namespace,
      type: "symbol",
      title: `Head cache ${key} symbol`,
      body: `function ${key}(){}`,
      properties: {},
      provenance: prov,
      derivation: "extracted" as const,
    })),
    edges: ["beta", "omega"].map((to) => ({
      type: "calls",
      from: "alpha",
      to,
      properties: {},
      provenance: prov,
      derivation: "inferred" as const,
    })),
  };
  const state = async () => {
    const nodes = (await plain.all({ namespace, include_inactive: "true" })).nodes;
    const edges = (await plain.allEdges(namespace, 0)).edges;
    return {
      nodes: nodes.map((n) => [n.clientKey, n.title, n.lifecycle]).sort(),
      edges: edges.map((e) => [e.type, e.lifecycle]).sort(),
    };
  };
  try {
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(2);
    // The second read still sees the first sync's own writes; the third sees nothing new.
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(0);
    reads.nodes = reads.edges = 0;
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(0);
    expect(reads).toEqual({ nodes: 0, edges: 0 });

    // Changes made outside this client: revise a node, supersede an edge.
    const node = (await plain.all({ namespace })).nodes.find((n) => n.clientKey === "beta");
    const edge = (await plain.allEdges(namespace)).edges[0];
    if (!node || !edge) throw new Error("fixture missing");
    await plain.submit({
      contributionId: newId(),
      summary: "outside change",
      nodes: [],
      edges: [],
      revisions: [
        {
          nodeId: node.id,
          expectedRevision: node.revision,
          title: "Changed elsewhere",
          body: node.body,
          properties: {},
          provenance: prov,
          derivation: "extracted",
          lifecycle: "active",
        },
      ],
      edgeRevisions: [
        {
          edgeId: edge.id,
          expectedRevision: edge.revision,
          provenance: edge.provenance,
          lifecycle: "superseded",
          reason: "outside change",
        },
      ],
    });
    reads.nodes = reads.edges = 0;
    const repaired = await reconcile(cached, snapshot, namespace);
    expect(repaired.contributions).toBe(2);
    // Only the changed heads came back, not the whole namespace.
    expect(reads.nodes).toBeLessThanOrEqual(1);
    expect(reads.edges).toBeLessThanOrEqual(1);
    const converged = await state();
    expect(converged.nodes.find((n) => n[0] === "beta")?.[1]).toBe("Head cache beta symbol");
    // An uncached reconcile finds nothing left to do and sees the same graph.
    expect((await reconcile(plain, snapshot, namespace)).contributions).toBe(0);
    expect(await state()).toEqual(converged);
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(0);

    // A node superseded elsewhere hides its edges from a full read; when the sync revives it, the
    // unchanged edge comes back without a newer revision, so it must not be created again.
    const omega = (await plain.all({ namespace })).nodes.find((n) => n.clientKey === "omega");
    if (!omega) throw new Error("fixture missing");
    await plain.submit({
      contributionId: newId(),
      summary: "outside supersede",
      nodes: [],
      edges: [],
      revisions: [
        {
          nodeId: omega.id,
          expectedRevision: omega.revision,
          lifecycle: "superseded",
          reason: "outside change",
          provenance: omega.provenance,
        },
      ],
      edgeRevisions: [],
    });
    await cached.edgeHeads(namespace, true);
    const edgesBefore = (await plain.allEdges(namespace, 0)).edges.length;
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(1);
    expect((await plain.allEdges(namespace, 0)).edges.length).toBe(edgesBefore);
    expect((await plain.allEdges(namespace)).edges).toHaveLength(2);
    const revivedState = await state();
    expect((await reconcile(plain, snapshot, namespace)).contributions).toBe(0);
    expect(await state()).toEqual(revivedState);

    // A corrupt entry falls back to a full read and is rewritten.
    for (const k of data.keys()) data.set(k, "{corrupt");
    reads.nodes = reads.edges = 0;
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(0);
    expect(reads.nodes).toBe(3);
    expect(reads.edges).toBe(2);
    for (const v of data.values()) expect(JSON.parse(v)).toMatchObject({ v: 1 });

    // A stored revision above the server's (database reset) also falls back to a full read.
    for (const [k, v] of data) {
      const entry = JSON.parse(v) as { revision: number };
      data.set(k, JSON.stringify({ ...entry, revision: entry.revision + 1_000_000 }));
    }
    reads.nodes = reads.edges = 0;
    expect((await reconcile(cached, snapshot, namespace)).contributions).toBe(0);
    expect(reads.nodes).toBe(3);
    expect(reads.edges).toBe(2);
    for (const v of data.values())
      expect((JSON.parse(v) as { revision: number }).revision).toBeLessThan(1_000_000);
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) =>
      server.close(() => {
        resolve();
      }),
    );
  }
});
