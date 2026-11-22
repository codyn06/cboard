/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from asserted fixture contributions. */
import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { AccessService, issueAccessToken, type GraphPrincipal } from "@cboard/access";
import { newId, type Uuid } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// Publish gate (#192, owner decision 2026-11-22 "opt-in notes"): on a public project a hand-written
// node is visible to readers without project context only when marked public. Members see everything.
let w: World;
let api: RunningApi;
let access: AccessService;
let service: ContributionService;
let reader: GraphReader;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
  access = new AccessService(w.runtimePool);
  service = new ContributionService(w.runtimePool, access);
  reader = new GraphReader(w.runtimePool, access);
});
afterAll(async () => {
  await api.close();
  await w.close();
});

const url = [{ kind: "url" as const, ref: "https://example.org/gate" }];
const repo = [
  {
    kind: "repo" as const,
    repo: "fixture",
    commit: "a".repeat(40),
    path: "src/gate.ts",
    startLine: 1,
    endLine: 2,
  },
];
const anonymous = { kind: "anonymous" } as const;
const FULL = ["graph:read", "graph:contribute", "graph:context"];

async function user(): Promise<Uuid> {
  const id = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [id, `${id}@example.org`]);
  return id;
}
async function agent(project: string, userId: string, scopes: string[]): Promise<GraphPrincipal> {
  const client = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'gate test')", [client, userId]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    client,
    project,
    userId,
    scopes,
  ]);
  const { token } = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3_600_000));
  return access.authenticate("Bearer " + token);
}

async function setup(visibility: "public" | "private" = "public") {
  const [owner, editor, viewer, outsider] = [
    await user(),
    await user(),
    await user(),
    await user(),
  ];
  const created = await api.request("POST", "/v1/projects", {
    login: api.login(owner),
    body: { title: "Gate test", visibility },
  });
  expect(created.status).toBe(201);
  const project = (created.json as { id: string }).id;
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, editor]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'viewer',NULL)", [project, viewer]);
  const writer = await agent(project, owner, FULL);
  // A token of another project: it reads this public project with the anonymous reader's rights.
  const elsewhere = await setupOther();
  const submit = async (principal: GraphPrincipal, c: Record<string, unknown>) =>
    service.submitContribution(principal, project, { contributionId: newId(), ...c });
  return { project, owner, editor, viewer, outsider, writer, elsewhere, submit };
}
async function setupOther(): Promise<GraphPrincipal> {
  const owner = await user();
  const created = await api.request("POST", "/v1/projects", {
    login: api.login(owner),
    body: { title: "Other", visibility: "private" },
  });
  return agent((created.json as { id: string }).id, owner, FULL);
}
type Fixture = Awaited<ReturnType<typeof setup>>;

const visibilityPath = (f: Fixture, node: string) =>
  `/v1/projects/${f.project}/nodes/${node}/visibility`;
const put = (f: Fixture, node: string, by: Uuid | null, body: unknown = { public: true }) =>
  api.request("PUT", visibilityPath(f, node), {
    ...(by ? { login: api.login(by) } : {}),
    body,
  });

/** Two linked hand-written notes and a document page citing the first. */
async function notes(f: Fixture) {
  const tag = randomBytes(5).toString("hex");
  const r = await f.submit(f.writer, {
    nodes: [
      {
        ref: "a",
        type: "decision",
        title: "Alpha gate " + tag,
        body: "alpha " + tag,
        provenance: url,
      },
      {
        ref: "b",
        type: "claim",
        title: "Bravo wind " + tag,
        body: "bravo " + tag,
        provenance: url,
      },
    ],
    edges: [{ type: "supports", from: "b", to: "a", provenance: url }],
  });
  expect(r.status, JSON.stringify(r)).toBe("applied");
  const [a, b] = r.nodeIds as [string, string];
  const page = await f.submit(f.writer, {
    nodes: [
      {
        ref: "p",
        type: "document_page",
        title: "Gate page " + tag,
        body: `About alpha. [[cite:${a}]]`,
        properties: { document: "prd", order: 1 },
        provenance: url,
        public: true,
      },
    ],
    edges: [{ type: "derived_from", from: "p", to: a, provenance: url }],
  });
  expect(page.status, JSON.stringify(page)).toBe("applied");
  return { tag, a, b, page: page.nodeIds[0]! };
}

/** What a reader without project context can find, over every read path. */
async function seen(f: Fixture, who: GraphPrincipal, n: Awaited<ReturnType<typeof notes>>) {
  const all = ["research", "planning", "handoff", "documents"];
  const ids = new Set<string>();
  for (const node of (await reader.queryGraph(who, f.project, { layers: all, limit: 100 })).nodes)
    ids.add(node.id);
  const found = (await reader.queryGraph(who, f.project, { text: "alpha " + n.tag })).nodes;
  const asNode = async (id: string) =>
    reader.getNode(who, f.project, id).then(
      (r) => r.node.id,
      (e: unknown) => (e as { status: number }).status,
    );
  const edges = (
    await reader.queryEdges(who, f.project, undefined, undefined, 200, false, undefined, all)
  ).edges;
  const changed = (await reader.changedSince(who, f.project, 0, 100, undefined, all)).changes;
  const activity = await reader.activity(who, f.project, 30, all);
  const tree = (await reader.documentTree(who, f.project)).documents[0]!.pages.map((p) => p.id);
  const path = await reader.paths(who, f.project, n.b, n.a).then(
    (r) => r.path,
    (e: unknown) => (e as { status: number }).status,
  );
  return {
    ids,
    found: found.map((x) => x.id),
    a: await asNode(n.a),
    b: await asNode(n.b),
    edges: edges.map((e) => e.from + ">" + e.to),
    changed: changed.map((c) => c.id),
    touched: activity.items.flatMap((i) => i.nodeIds),
    tree,
    path,
  };
}

describe("reads of a public project", () => {
  it("hides an unmarked hand-written note from anonymous and foreign-token readers, on every path", async () => {
    const f = await setup();
    const n = await notes(f);
    for (const who of [anonymous, f.elsewhere]) {
      const s = await seen(f, who, n);
      expect(s.ids.size).toBe(0);
      expect(s.found).toEqual([]);
      expect(s.a).toBe(404);
      expect(s.b).toBe(404);
      expect(s.edges).toEqual([]);
      expect(s.changed).toEqual([]);
      expect(s.touched).toEqual([]);
      expect(s.tree).toEqual([]); // the page is public but cites a node that is not
      expect(s.path).toBe(404);
    }
    // A member sees all of it, each node flagged as not public.
    const members = await reader.queryGraph(f.writer, f.project, { limit: 100 });
    expect(members.nodes.map((x) => [x.id, x.public]).sort()).toEqual(
      [
        [n.a, false],
        [n.b, false],
      ].sort(),
    );
  });

  it("shows a node once marked public, only that node, and hides it again when unmarked", async () => {
    const f = await setup();
    const n = await notes(f);
    const marked = await put(f, n.a, f.editor);
    expect(marked.status, marked.text).toBe(200);
    expect(marked.json).toEqual({ id: n.a, public: true });
    for (const who of [anonymous, f.elsewhere]) {
      const s = await seen(f, who, n);
      expect([...s.ids].sort()).toEqual([n.a, n.page].sort());
      expect(s.found).toEqual([n.a]);
      expect(s.a).toBe(n.a);
      expect(s.b).toBe(404);
      expect(s.edges).toEqual([n.page + ">" + n.a]); // b supports a, but b is hidden
      expect(s.changed).toContain(n.a);
      expect(s.changed).not.toContain(n.b);
      expect(s.touched).toContain(n.a);
      expect(s.touched).not.toContain(n.b);
      expect(s.tree).toEqual([n.page]); // everything it cites is public now
      expect(s.path).toBe(404);
    }
    expect((await put(f, n.a, f.editor)).status).toBe(200); // idempotent
    expect((await put(f, n.b, f.owner)).status).toBe(200);
    const both = await seen(f, anonymous, n);
    expect(both.edges.sort()).toEqual([n.b + ">" + n.a, n.page + ">" + n.a].sort());
    expect(both.path).toEqual([n.b, n.a]);

    const off = await put(f, n.a, f.owner, { public: false });
    expect(off.json).toEqual({ id: n.a, public: false });
    expect((await put(f, n.a, f.owner, { public: false })).status).toBe(200);
    const after = await seen(f, anonymous, n);
    expect(after.a).toBe(404);
    expect(after.tree).toEqual([]);
    expect([...after.ids]).toEqual([n.b]);
    const flagged = await reader.getNode(f.writer, f.project, n.a);
    expect(flagged.node.public).toBe(false);
  });

  it("never lets a mark expose a repo-derived or project_context node", async () => {
    const f = await setup();
    const r = await f.submit(f.writer, {
      nodes: [
        {
          type: "file",
          namespace: "code:gate",
          clientKey: "f",
          title: "src/gate.ts",
          provenance: repo,
        },
        { type: "requirement", title: "Docs requirement", body: "from docs", provenance: repo },
      ],
    });
    expect(r.status, JSON.stringify(r)).toBe("applied");
    for (const id of r.nodeIds) {
      const res = await put(f, id, f.editor);
      expect(res.status).toBe(400);
      // Even a stray row (set outside the API) cannot make the node visible.
      await w.owner.query(
        "INSERT INTO graph_node_public(project_id,node_id,set_by_kind,set_by,graph_revision) VALUES($1,$2,'human',$3,0)",
        [f.project, id, f.owner],
      );
      for (const who of [anonymous, f.elsewhere])
        await expect(reader.getNode(who, f.project, id)).rejects.toMatchObject({ status: 404 });
    }
    // Unmarking is harmless and allowed.
    expect((await put(f, r.nodeIds[0]!, f.editor, { public: false })).status).toBe(200);
  });
});

describe("PUT /v1/projects/:id/nodes/:nodeId/visibility", () => {
  it("lets editors and owners mark, and refuses viewers, outsiders and anonymous callers", async () => {
    const f = await setup();
    const n = await notes(f);
    const count = async () =>
      (
        await w.owner.query<{ n: number }>(
          "SELECT count(*)::int n FROM graph_node_public WHERE project_id=$1 AND node_id=$2",
          [f.project, n.a],
        )
      ).rows[0]!.n;
    expect((await put(f, n.a, f.viewer)).status).toBe(403);
    // A signed-in non-member of a public project can read it, so they get 403, not 404.
    expect((await put(f, n.a, f.outsider)).status).toBe(403);
    expect((await put(f, n.a, null)).status).toBe(401);
    expect(await count()).toBe(0);
    expect((await put(f, n.a, f.editor)).status).toBe(200);
    expect(await count()).toBe(1);
    const row = (
      await w.owner.query<{ set_by_kind: string; set_by: string }>(
        "SELECT set_by_kind,set_by FROM graph_node_public WHERE project_id=$1 AND node_id=$2",
        [f.project, n.a],
      )
    ).rows[0];
    expect(row).toEqual({ set_by_kind: "human", set_by: f.editor });
    expect((await put(f, n.a, f.viewer, { public: false })).status).toBe(403);
    expect(await count()).toBe(1);
  });

  it("hides a private project from outsiders and validates the request", async () => {
    const f = await setup("private");
    const n = await notes(f);
    expect((await put(f, n.a, f.outsider)).status).toBe(404);
    expect((await put(f, newId(), f.editor)).status).toBe(404);
    expect((await put(f, "not-a-uuid", f.editor)).status).toBe(404);
    for (const body of [{}, { public: "yes" }, { public: 1 }])
      expect((await put(f, n.a, f.editor, body)).status).toBe(400);
    expect((await put(f, n.a, f.editor)).status).toBe(200);
  });

  it("refuses a node of another project and any change on an archived project", async () => {
    const f = await setup();
    const other = await setup();
    const n = await notes(f);
    const m = await notes(other);
    expect((await put(f, m.a, f.editor)).status).toBe(404);
    expect((await put(f, n.a, f.owner)).status).toBe(200);
    const archived = await api.request("POST", `/v1/projects/${f.project}/archive`, {
      login: api.login(f.owner),
    });
    expect(archived.status).toBe(200);
    expect((await put(f, n.b, f.owner)).status).toBe(409);
    expect((await put(f, n.a, f.owner, { public: false })).status).toBe(409);
  });
});

describe("changed_since and later revisions", () => {
  const changedIds = async (f: Fixture, who: GraphPrincipal, since: number) =>
    (await reader.changedSince(who, f.project, since, 100)).changes.map((c) => c.id);
  const revision = async (f: Fixture) =>
    Number(
      (
        await w.owner.query<{ revision: string }>(
          "SELECT revision::text FROM graph_sequences WHERE project_id=$1",
          [f.project],
        )
      ).rows[0]!.revision,
    );

  it("reports a newly published node to readers without project context, and advances the revision", async () => {
    const f = await setup();
    const n = await notes(f);
    const before = await revision(f);
    expect(await changedIds(f, anonymous, before)).toEqual([]);
    expect((await put(f, n.a, f.editor)).status).toBe(200);
    expect(await revision(f)).toBe(before + 1);
    for (const who of [anonymous, f.elsewhere]) {
      expect(await changedIds(f, who, before)).toEqual([n.a]);
      expect(await changedIds(f, who, before + 1)).toEqual([]);
    }
    // No change, no new revision.
    expect((await put(f, n.a, f.editor)).status).toBe(200);
    expect((await put(f, n.b, f.editor, { public: false })).status).toBe(200);
    expect(await revision(f)).toBe(before + 1);
    expect((await put(f, n.a, f.editor, { public: false })).status).toBe(200);
    expect(await revision(f)).toBe(before + 2);
    // Publishing through a contribution that does not otherwise touch the node.
    const r = await f.submit(f.writer, {
      revisions: [{ nodeId: n.b, expectedRevision: 1, public: true, provenance: url }],
    });
    expect(r.status, JSON.stringify(r)).toBe("applied");
    expect(await changedIds(f, anonymous, before + 2)).toEqual([n.b]);
  });

  it("removes the mark when a revision makes the node repo-derived, so a later revision does not republish it", async () => {
    const f = await setup();
    const n = await notes(f);
    expect((await put(f, n.a, f.editor)).status).toBe(200);
    const seenBy = async () => (await seen(f, anonymous, n)).a;
    expect(await seenBy()).toBe(n.a);
    const toRepo = await f.submit(f.writer, {
      revisions: [{ nodeId: n.a, expectedRevision: 1, provenance: repo }],
    });
    expect(toRepo.status, JSON.stringify(toRepo)).toBe("applied");
    expect(await seenBy()).toBe(404);
    const back = await f.submit(f.writer, {
      revisions: [{ nodeId: n.a, expectedRevision: 2, provenance: url }],
    });
    expect(back.status, JSON.stringify(back)).toBe("applied");
    expect(await seenBy()).toBe(404);
    const rows = await w.owner.query("SELECT 1 FROM graph_node_public WHERE node_id=$1", [n.a]);
    expect(rows.rowCount).toBe(0);
  });

  it("warns, rather than dropping the flag silently, when a revision names an unknown node", async () => {
    const f = await setup();
    const r = await f.submit(f.writer, {
      revisions: [{ nodeId: newId(), expectedRevision: 1, public: true, provenance: url }],
    });
    expect(r.status).toBe("returned");
    expect(r.conflicts.map((c) => c.code)).toEqual(["INVALID_TARGET"]);
    expect(r.warnings).toEqual([
      expect.objectContaining({ code: "PUBLIC_NOT_ALLOWED", field: "revisions", item: 0 }),
    ]);
  });
});

describe("submit_contribution public flag", () => {
  it("publishes with a new node or a revision, keeps the mark across revisions, and unpublishes", async () => {
    const f = await setup();
    const tag = randomBytes(5).toString("hex");
    const r = await f.submit(f.writer, {
      nodes: [
        { type: "claim", title: "Open claim " + tag, provenance: url, public: true },
        { type: "decision", title: "Quiet decision " + tag, provenance: url },
      ],
    });
    expect(r.status, JSON.stringify(r)).toBe("applied");
    expect(r.warnings.filter((x) => x.code === "PUBLIC_NOT_ALLOWED")).toEqual([]);
    const [open, quiet] = r.nodeIds as [string, string];
    const visible = async () =>
      (await reader.queryGraph(anonymous, f.project, { limit: 50 })).nodes.map((x) => x.id);
    expect(await visible()).toEqual([open]);
    // A revision without the flag leaves the mark alone.
    const body = await f.submit(f.writer, {
      revisions: [{ nodeId: open, expectedRevision: 1, body: "more", provenance: url }],
    });
    expect(body.status, JSON.stringify(body)).toBe("applied");
    expect(await visible()).toEqual([open]);
    const flip = await f.submit(f.writer, {
      revisions: [
        { nodeId: quiet, expectedRevision: 1, public: true, provenance: url },
        { nodeId: open, expectedRevision: 2, public: false, provenance: url },
      ],
    });
    expect(flip.status, JSON.stringify(flip)).toBe("applied");
    expect(await visible()).toEqual([quiet]);
    const row = (
      await w.owner.query<{ set_by_kind: string; set_by: string }>(
        "SELECT set_by_kind,set_by FROM graph_node_public WHERE project_id=$1 AND node_id=$2",
        [f.project, quiet],
      )
    ).rows[0]!;
    expect(row.set_by_kind).toBe("agent");
    expect(f.writer.kind === "agent" && row.set_by).toBe(f.writer.kind === "agent" && f.writer.id);
  });

  it("applies the rest and warns PUBLIC_NOT_ALLOWED for a repo-derived node or a token without graph:contribute", async () => {
    const f = await setup();
    const tag = randomBytes(5).toString("hex");
    const repoNode = await f.submit(f.writer, {
      nodes: [
        {
          type: "symbol",
          namespace: "code:gate",
          clientKey: "s" + tag,
          title: "gate#" + tag,
          provenance: repo,
          public: true,
        },
      ],
    });
    expect(repoNode.status, JSON.stringify(repoNode)).toBe("applied");
    expect(repoNode.warnings).toEqual([
      expect.objectContaining({ code: "PUBLIC_NOT_ALLOWED", field: "nodes", item: 0 }),
    ]);
    // An extractor token (graph:context only) may write project context but never publish.
    const extractor = await agent(f.project, f.owner, ["graph:read", "graph:context"]);
    const ctx = await f.submit(extractor, {
      nodes: [
        {
          type: "file",
          namespace: "code:gate2",
          clientKey: "f" + tag,
          title: "src/" + tag + ".ts",
          provenance: repo,
          public: true,
        },
      ],
    });
    expect(ctx.status, JSON.stringify(ctx)).toBe("applied");
    expect(ctx.warnings.map((x) => x.code)).toEqual(["PUBLIC_NOT_ALLOWED"]);
    const rows = await w.owner.query("SELECT 1 FROM graph_node_public WHERE project_id=$1", [
      f.project,
    ]);
    expect(rows.rowCount).toBe(0);
    for (const id of [...repoNode.nodeIds, ...ctx.nodeIds])
      await expect(reader.getNode(anonymous, f.project, id)).rejects.toMatchObject({ status: 404 });
  });

  it("cannot be used by a viewer's token: the contribution is refused whole", async () => {
    const f = await setup();
    const viewerBot = await agent(f.project, f.viewer, FULL);
    await expect(
      f.submit(viewerBot, {
        nodes: [{ type: "claim", title: "From a viewer", provenance: url, public: true }],
      }),
    ).rejects.toMatchObject({ status: 403 });
    const rows = await w.owner.query("SELECT 1 FROM graph_node_public WHERE project_id=$1", [
      f.project,
    ]);
    expect(rows.rowCount).toBe(0);
    const editor = await agent(f.project, f.editor, FULL);
    const ok = await f.submit(editor, {
      nodes: [{ type: "claim", title: "From an editor", provenance: url, public: true }],
    });
    expect(ok.status).toBe("applied");
    expect(
      (await reader.queryGraph(anonymous, f.project, { limit: 10 })).nodes.map((x) => x.id),
    ).toEqual(ok.nodeIds);
  });
});

describe("migration 021 backfill", () => {
  it("marks existing hand-written head nodes of public projects, and nothing else", async () => {
    const sql = readFileSync(
      new URL("../../packages/postgres/migrations/021_node_public.sql", import.meta.url),
      "utf8",
    );
    const backfill = /INSERT INTO graph_node_public[\s\S]*?;/.exec(sql)![0];
    const pub = await setup("public");
    const priv = await setup("private");
    const tag = randomBytes(5).toString("hex");
    const seed = (f: Fixture) =>
      f.submit(f.writer, {
        nodes: [
          { type: "claim", title: "Hand " + tag, provenance: url },
          {
            type: "file",
            namespace: "code:bf",
            clientKey: "f",
            title: "ctx " + tag,
            provenance: url,
          },
          { type: "requirement", title: "Repo " + tag, provenance: repo },
        ],
      });
    const [p, q] = [await seed(pub), await seed(priv)];
    expect(p.status, JSON.stringify(p)).toBe("applied");
    await w.owner.query("DELETE FROM graph_node_public"); // as if the table were new
    await w.owner.query(backfill);
    const marked = await w.owner.query<{ project_id: string; node_id: string }>(
      "SELECT project_id,node_id FROM graph_node_public WHERE project_id=ANY($1)",
      [[pub.project, priv.project]],
    );
    expect(marked.rows).toEqual([{ project_id: pub.project, node_id: p.nodeIds[0] }]);
    expect(q.status).toBe("applied");
    const reads = await reader.queryGraph(anonymous, pub.project, { limit: 10 });
    expect(reads.nodes.map((x) => x.id)).toEqual([p.nodeIds[0]]);
  });
});
