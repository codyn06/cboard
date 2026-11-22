/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs are asserted from successful fixture contributions. */
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import {
  ContributionService,
  GraphHealthService,
  GraphReader,
  renderDocument,
  type DocumentPageRead,
  type DocumentTree,
} from "@cboard/graph";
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
const url = [{ kind: "url" as const, ref: "https://example.org/read" }];
const repo = [
  {
    kind: "repo" as const,
    repo: "https://github.com/example/private",
    commit: "abcdef0123456789abcdef0123456789abcdef01",
    path: "src/secret.ts",
    startLine: 3,
    endLine: 9,
  },
];
const cite = (id: string) => `[[cite:${id}]]`;
const anonymous = { kind: "anonymous" } as const;

async function fixture() {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'read test','public',$2)", [project, user]);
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
  const submit = (c: Record<string, unknown>) =>
    service.submitContribution(principal, project, { contributionId: newId(), ...c });
  const k = await submit({
    nodes: [
      { type: "claim", title: "Pelicans migrate", body: "k1", provenance: url, public: true },
      { type: "claim", title: "Quartz needs calibration", body: "k2", provenance: repo },
      { type: "claim", title: "Tides follow the moon", body: "k3", provenance: url, public: true },
    ],
  });
  return {
    project,
    pat,
    principal,
    submit,
    reader: new GraphReader(w.runtimePool, access),
    health: new GraphHealthService(w.runtimePool, access),
    k1: k.nodeIds[0]!, // public
    k2: k.nodeIds[1]!, // repo-derived: hidden from anonymous readers
    k3: k.nodeIds[2]!, // public
  };
}
type Fixture = Awaited<ReturnType<typeof fixture>>;

async function write(
  f: Fixture,
  title: string,
  body: string,
  properties: Record<string, unknown>,
  cited: string[],
  parent?: string,
) {
  const r = await f.submit({
    nodes: [
      { ref: "p", type: "document_page", title, body, properties, provenance: url, public: true },
    ],
    edges: [
      ...cited.map((to) => ({ type: "derived_from", from: "p", to, provenance: url })),
      ...(parent ? [{ type: "part_of", from: "p", to: parent, provenance: url }] : []),
    ],
  });
  expect(r.status).toBe("applied");
  return r.nodeIds[0]!;
}
const prdPage = (order: number, extra: Record<string, unknown> = {}) => ({
  document: "prd",
  order,
  ...extra,
});

describe("document tree", () => {
  it("lists the four core documents even when empty", async () => {
    const f = await fixture();
    const tree = await f.reader.documentTree(f.principal, f.project);
    expect(tree.documents.map((d) => [d.slug, d.title, d.pages.length, d.lastWritten])).toEqual([
      ["prd", "PRD", 0, null],
      ["research", "Research", 0, null],
      ["plan", "Plan", 0, null],
      ["handoff", "Handoff", 0, null],
    ]);
    expect(tree.documents.every((d) => d.core && !d.stale)).toBe(true);
  });

  it("orders pages by `order`, nests subpages, adds further documents", async () => {
    const f = await fixture();
    const text = `Text ${cite(f.k1)}`;
    const second = await write(f, "Decisions", text, prdPage(2), [f.k1]);
    const first = await write(f, "Overview", text, prdPage(1, { overview: true }), [f.k1]);
    const t3 = `Text ${cite(f.k3)}`;
    const subB = await write(f, "Sub B", t3, prdPage(2), [f.k3], second);
    const subA = await write(f, "Sub A", t3, prdPage(1), [f.k3], second);
    await write(
      f,
      "Layers",
      t3,
      { document: "architecture", documentTitle: "Architecture", order: 1 },
      [f.k3],
    );

    const tree = await f.reader.documentTree(f.principal, f.project);
    expect(tree.documents.map((d) => d.slug)).toEqual([
      "prd",
      "research",
      "plan",
      "handoff",
      "architecture",
    ]);
    const prd = tree.documents[0]!;
    expect(prd.pages.map((p) => [p.id, p.overview, p.stale])).toEqual([
      [first, true, false],
      [second, false, false],
    ]);
    expect(prd.pages[1]!.children.map((c) => c.id)).toEqual([subA, subB]);
    expect(prd.pages[0]).toMatchObject({ title: "Overview", children: [] });
    const written = prd.pages.flatMap((p) => [p, ...p.children]).map((p) => p.lastWritten);
    expect(prd.lastWritten).toBe(written.sort().at(-1));
    expect(tree.documents[4]).toMatchObject({ title: "Architecture", core: false });
    expect(tree.revision).toBeGreaterThan(0);
  });
});

describe("document page", () => {
  it("resolves citations in order of first use with readable sources, and reading-order neighbours", async () => {
    const f = await fixture();
    const overview = await write(f, "Overview", `A ${cite(f.k1)}`, prdPage(1, { overview: true }), [
      f.k1,
    ]);
    const body = `## Why\n\nQuartz. ${cite(f.k2)}\n\nPelicans. ${cite(f.k1)} Again ${cite(f.k2)}`;
    const mid = await write(f, "Findings", body, prdPage(2), [f.k2, f.k1]);
    const sub = await write(f, "Detail", `D ${cite(f.k3)}`, prdPage(1), [f.k3], mid);
    const last = await write(f, "Risks", `R ${cite(f.k3)}`, prdPage(3), [f.k3]);

    const page = await f.reader.documentPage(f.principal, f.project, "prd", mid);
    expect(page.document).toEqual({ slug: "prd", title: "PRD" });
    expect(page.page).toMatchObject({ id: mid, title: "Findings", body, order: 2, stale: false });
    expect(page.citations).toEqual([
      {
        number: 1,
        nodeId: f.k2,
        title: "Quartz needs calibration",
        type: "claim",
        status: null,
        sources: ["src/secret.ts:3-9 @ abcdef0"],
        available: true,
      },
      {
        number: 2,
        nodeId: f.k1,
        title: "Pelicans migrate",
        type: "claim",
        status: null,
        sources: ["https://example.org/read"],
        available: true,
      },
    ]);
    expect(page.stale).toEqual([]);
    expect(page.parent).toBeNull();
    expect(page.children).toEqual([{ id: sub, title: "Detail" }]);
    expect(page.prev).toEqual({ id: overview, title: "Overview" });
    expect(page.next).toEqual({ id: sub, title: "Detail" });
    const subRead = await f.reader.documentPage(f.principal, f.project, "prd", sub);
    expect(subRead.parent).toEqual({ id: mid, title: "Findings" });
    expect(subRead.prev?.id).toBe(mid);
    expect(subRead.next?.id).toBe(last);
    expect((await f.reader.documentPage(f.principal, f.project, "prd", last)).next).toBeNull();
  });

  it("is 404 for a missing page or the wrong document", async () => {
    const f = await fixture();
    const id = await write(f, "Overview", `A ${cite(f.k1)}`, prdPage(1), [f.k1]);
    await expect(f.reader.documentPage(f.principal, f.project, "plan", id)).rejects.toMatchObject({
      status: 404,
    });
    await expect(
      f.reader.documentPage(f.principal, f.project, "prd", newId()),
    ).rejects.toMatchObject({ status: 404 });
  });
});

describe("staleness", () => {
  it("flips when a cited node is revised, shows in graph_health, clears when the page is revised", async () => {
    const f = await fixture();
    const body = `A ${cite(f.k1)} B ${cite(f.k3)}`;
    const id = await write(f, "Overview", body, prdPage(1), [f.k1, f.k3]);
    expect((await f.health.health(f.principal, f.project)).stalePages).toEqual({
      count: 0,
      examples: [],
    });

    const rev = await f.submit({
      revisions: [
        { nodeId: f.k1, expectedRevision: 1, title: "Pelicans migrate in autumn", provenance: url },
      ],
    });
    expect(rev.status).toBe("applied");
    const page = await f.reader.documentPage(f.principal, f.project, "prd", id);
    expect(page.page.stale).toBe(true);
    expect(page.stale).toEqual([
      { id: f.k1, title: "Pelicans migrate in autumn", revised: expect.any(String) as string },
    ]);
    const tree = await f.reader.documentTree(f.principal, f.project);
    expect(tree.documents[0]).toMatchObject({ stale: true, pages: [{ id, stale: true }] });
    expect((await f.health.health(f.principal, f.project)).stalePages).toEqual({
      count: 1,
      examples: [{ id, title: "Overview", document: "prd", changed: 1 }],
    });

    const refresh = await f.submit({
      revisions: [{ nodeId: id, expectedRevision: 1, body: body + " (updated)", provenance: url }],
    });
    expect(refresh.status).toBe("applied");
    expect((await f.reader.documentPage(f.principal, f.project, "prd", id)).page.stale).toBe(false);
    expect((await f.health.health(f.principal, f.project)).stalePages.count).toBe(0);
  });
});

describe("visibility", () => {
  it("hides a page citing a repo-derived node from anonymous readers, tree and page, without leaking titles", async () => {
    const f = await fixture();
    const open = await write(f, "Open page", `P ${cite(f.k1)}`, prdPage(1), [f.k1]);
    const closed = await write(f, "Closed page", `Q ${cite(f.k2)} ${cite(f.k1)}`, prdPage(2), [
      f.k2,
      f.k1,
    ]);
    await write(
      f,
      "Only private",
      `Q ${cite(f.k2)}`,
      { document: "secret", documentTitle: "Secret doc", order: 1 },
      [f.k2],
    );

    const anon = await f.reader.documentTree(anonymous, f.project);
    expect(anon.documents.map((d) => d.slug)).toEqual(["prd", "research", "plan", "handoff"]);
    expect(anon.documents[0]!.pages.map((p) => p.id)).toEqual([open]);
    expect(JSON.stringify(anon)).not.toContain("Closed page");
    const seen = await f.reader.documentPage(anonymous, f.project, "prd", open);
    expect(seen.citations.map((c) => c.title)).toEqual(["Pelicans migrate"]);
    await expect(f.reader.documentPage(anonymous, f.project, "prd", closed)).rejects.toMatchObject({
      status: 404,
    });
    await expect(
      f.reader.documentPage(anonymous, f.project, "secret", closed),
    ).rejects.toMatchObject({ status: 404 });

    // A member sees everything, including the repo-derived citation title.
    const member = await f.reader.documentTree(f.principal, f.project);
    expect(member.documents[0]!.pages.map((p) => p.id)).toEqual([open, closed]);
    const full = await f.reader.documentPage(f.principal, f.project, "prd", closed);
    expect(full.citations[0]).toMatchObject({ title: "Quartz needs calibration", available: true });
    expect((await f.reader.documentPages(anonymous, f.project, "secret")).document).toBeNull();
  });
});

describe("visibility across every read path", () => {
  it("hides a page citing a non-public node from anonymous readers everywhere", async () => {
    const f = await fixture();
    const open = await write(f, "Open page", `P ${cite(f.k1)}`, prdPage(1), [f.k1]);
    const closed = await write(f, "Closed page", `Q ${cite(f.k2)} ${cite(f.k1)}`, prdPage(2), [
      f.k2,
      f.k1,
    ]);
    const docs = ["documents"];
    const ids = (r: { nodes: { id: string }[] }) => r.nodes.map((n) => n.id);
    const changed = async (principal: typeof anonymous | typeof f.principal) =>
      (await f.reader.changedSince(principal, f.project, 0, 100, undefined, docs)).changes.map(
        (c) => c.id,
      );
    const touched = async (principal: typeof anonymous | typeof f.principal) =>
      (await f.reader.activity(principal, f.project, 30, docs)).items.flatMap((i) => i.nodeIds);
    const edgeFrom = async (principal: typeof anonymous | typeof f.principal) =>
      (
        await f.reader.queryEdges(
          principal,
          f.project,
          undefined,
          undefined,
          300,
          false,
          undefined,
          docs,
        )
      ).edges.map((e) => e.from);

    await expect(f.reader.getNode(anonymous, f.project, closed)).rejects.toMatchObject({
      status: 404,
    });
    expect((await f.reader.getNode(anonymous, f.project, open)).node.id).toBe(open);
    expect(ids(await f.reader.queryGraph(anonymous, f.project, { layers: docs }))).toEqual([open]);
    expect(ids(await f.reader.viewPage(anonymous, f.project, ["document_page"]))).toEqual([open]);
    expect(await edgeFrom(anonymous)).toContain(open);
    expect(await edgeFrom(anonymous)).not.toContain(closed);
    expect(await changed(anonymous)).toContain(open);
    expect(await changed(anonymous)).not.toContain(closed);
    expect(await touched(anonymous)).toContain(open);
    expect(await touched(anonymous)).not.toContain(closed);
    await expect(f.reader.paths(anonymous, f.project, f.k1, closed)).rejects.toMatchObject({
      status: 404,
    });
    expect((await f.reader.paths(anonymous, f.project, f.k1, open)).path).toEqual([f.k1, open]);

    // Members still see both.
    expect(ids(await f.reader.queryGraph(f.principal, f.project, { layers: docs })).sort()).toEqual(
      [open, closed].sort(),
    );
    expect(await changed(f.principal)).toContain(closed);
    expect(await edgeFrom(f.principal)).toContain(closed);
    expect(await touched(f.principal)).toContain(closed);
  });

  it("leaves pages out of edge, change and activity reads unless the documents layer is named", async () => {
    const f = await fixture();
    const page = await write(f, "Open page", `P ${cite(f.k1)}`, prdPage(1), [f.k1]);
    const read = (layers?: string[]) =>
      Promise.all([
        f.reader.queryEdges(
          f.principal,
          f.project,
          undefined,
          undefined,
          300,
          false,
          undefined,
          layers,
        ),
        f.reader.changedSince(f.principal, f.project, 0, 100, undefined, layers),
        f.reader.activity(f.principal, f.project, 30, layers),
      ]);
    const [edges, changes, activity] = await read();
    expect(edges.edges.some((e) => e.from === page)).toBe(false);
    expect(changes.changes.some((c) => c.id === page)).toBe(false);
    expect(activity.items.some((i) => i.nodeIds.includes(page))).toBe(false);
    const [edgesOn, changesOn, activityOn] = await read(["documents"]);
    expect(edgesOn.edges.some((e) => e.from === page)).toBe(true);
    expect(changesOn.changes.some((c) => c.id === page)).toBe(true);
    expect(activityOn.items.some((i) => i.nodeIds.includes(page))).toBe(true);
    // A node read by id is unaffected.
    expect((await f.reader.getNode(f.principal, f.project, page)).node.id).toBe(page);
  });
});

describe("render_view and routes", () => {
  it("returns written pages as Markdown, the raw listing with a note otherwise; serves both REST routes", async () => {
    const f = await fixture();
    const secret = randomBytes(48);
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const client = new Client({ name: "integration", version: "1" });
    const view = async (name: string) =>
      JSON.parse(
        (
          (await client.callTool({
            name: "render_view",
            arguments: { project_id: f.project, view: name },
          })) as { content: { text: string }[] }
        ).content[0]!.text,
      ) as { data: { markdown: string; truncated: boolean } };
    try {
      await client.connect(
        new StreamableHTTPClientTransport(new URL(base + "/mcp"), {
          requestInit: { headers: { authorization: `Bearer ${f.pat.token}` } },
        }),
      );
      const id = await write(
        f,
        "Overview",
        `Pelicans. ${cite(f.k1)}`,
        prdPage(1, { overview: true }),
        [f.k1],
      );
      await write(
        f,
        "Layers",
        `Tides. ${cite(f.k3)}`,
        { document: "architecture", documentTitle: "Architecture", order: 1 },
        [f.k3],
      );

      const written = (await view("prd")).data.markdown;
      expect(written).toContain("# PRD\n\n## Overview\n\nPelicans. [^1]");
      expect(written).toContain("[^1]: Pelicans migrate. Sources: https://example.org/read");
      expect(written).not.toContain("No written document yet");
      expect((await view("architecture")).data.markdown).toContain("# Architecture");

      const fallback = (await view("plan")).data.markdown;
      expect(
        fallback.startsWith("No written document yet; showing the raw graph listing.\n\n# PLAN"),
      ).toBe(true);
      const unknown = (await client.callTool({
        name: "render_view",
        arguments: { project_id: f.project, view: "nothing" },
      })) as { isError?: boolean };
      expect(unknown.isError).toBe(true);

      const get = (path: string, auth = true) =>
        fetch(`${base}/v1/graph/projects/${f.project}/${path}`, {
          headers: auth ? { authorization: `Bearer ${f.pat.token}` } : {},
        });
      const tree = (await (await get("documents")).json()) as DocumentTree;
      expect(tree.documents[0]!.pages[0]).toMatchObject({ id, title: "Overview", overview: true });
      const page = (await (await get(`documents/prd/pages/${id}`)).json()) as DocumentPageRead;
      expect(page.citations[0]).toMatchObject({ number: 1, nodeId: f.k1 });
      expect((await get(`documents/prd/pages/${newId()}`)).status).toBe(404);
      // Anonymous reader of a public project: same routes, publishable content only.
      expect((await get(`documents/prd/pages/${id}`, false)).status).toBe(200);
      // The raw listing route is unchanged.
      expect((await get("views/prd")).status).toBe(200);
    } finally {
      await client.close();
      await new Promise((r) => server.close(r));
    }
  });

  it("pages a long document by page with nextCursor", async () => {
    const f = await fixture();
    const filler = (head: string) => head + " " + "word ".repeat(5500);
    for (let i = 1; i <= 4; i++)
      await write(f, `Part ${String(i)}`, filler(`Part ${String(i)} ${cite(f.k1)}`), prdPage(i), [
        f.k1,
      ]);
    const first = await renderDocument(f.reader, f.principal, f.project, "prd");
    expect(first.truncated).toBe(true);
    expect(Buffer.byteLength(first.markdown, "utf8")).toBeLessThan(75000);
    const seen = [first.markdown];
    let cursor = first.nextCursor;
    for (let guard = 0; cursor && guard < 6; guard++) {
      const next = await renderDocument(f.reader, f.principal, f.project, "prd", cursor);
      seen.push(next.markdown);
      cursor = next.truncated ? next.nextCursor : undefined;
    }
    for (let i = 1; i <= 4; i++) expect(seen.join("\n")).toContain(`## Part ${String(i)}`);
  });
});
