/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs are asserted from successful fixture contributions. */
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { searchGraph } from "@cboard/mcp";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";

let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});
const source = [{ kind: "url" as const, ref: "https://example.org/documents" }];
async function fixture() {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'documents test','public',$2)", [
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
  const reader = new GraphReader(w.runtimePool, access);
  const submit = (c: Record<string, unknown>) =>
    service.submitContribution(principal, project, { contributionId: newId(), ...c });
  const knowledge = await submit({
    nodes: [
      { type: "claim", title: "Pelicans migrate along coastlines", body: "k1", provenance: source },
      { type: "claim", title: "Quartz sampling needs calibration", body: "k2", provenance: source },
    ],
  });
  return {
    project,
    principal,
    service,
    reader,
    submit,
    k1: knowledge.nodeIds[0]!,
    k2: knowledge.nodeIds[1]!,
  };
}
type Fixture = Awaited<ReturnType<typeof fixture>>;
const cite = (id: string) => `[[cite:${id}]]`;
const page = (title: string, body: string, properties: Record<string, unknown>, ref = "p") => ({
  ref,
  type: "document_page",
  title,
  body,
  properties,
  provenance: source,
});
const derived = (from: string, to: string) => ({
  type: "derived_from",
  from,
  to,
  provenance: source,
});
const prd = (order = 1, extra: Record<string, unknown> = {}) => ({
  document: "prd",
  order,
  ...extra,
});
const codes = (r: { conflicts: { code: string }[] }) => r.conflicts.map((c) => c.code);
const warned = (r: { warnings: { code: string }[] }) => r.warnings.map((x) => x.code);
async function validPage(f: Fixture, title = "Product overview") {
  const r = await f.submit({
    nodes: [
      page(
        title,
        `Pelicans move. ${cite(f.k1)}\n\nQuartz needs care. ${cite(f.k2)}`,
        prd(1, { overview: true }),
      ),
    ],
    edges: [derived("p", f.k1), derived("p", f.k2)],
  });
  expect(r.status).toBe("applied");
  return r.nodeIds[0]!;
}

describe("document_page: write path", () => {
  it("applies a cited page with matching derived_from edges and no warnings", async () => {
    const f = await fixture();
    const r = await f.submit({
      nodes: [page("Product overview", `Pelicans move. ${cite(f.k1)}`, prd())],
      edges: [derived("p", f.k1)],
    });
    expect(r.status).toBe("applied");
    expect(r.warnings).toEqual([]);
    const got = await f.reader.getNode(f.principal, f.project, r.nodeIds[0]!);
    expect(got.node).toMatchObject({ type: "document_page", layer: "documents" });
  });

  it("holds a 20 KB page and a page of exactly 32 KB; other types stay at 8 KB", async () => {
    const f = await fixture();
    const filler = (n: number, head: string) => head + "x".repeat(n - head.length);
    const twenty = await f.submit({
      nodes: [page("Twenty kilobytes", filler(20_000, `Text ${cite(f.k1)} `), prd(1))],
      edges: [derived("p", f.k1)],
    });
    expect(twenty.status).toBe("applied");
    const full = await f.submit({
      nodes: [page("Thirty-two kilobytes", filler(32_768, `Text ${cite(f.k1)} `), prd(2))],
      edges: [derived("p", f.k1)],
    });
    expect(full.status).toBe("applied");
    const over = await f.submit({
      nodes: [page("Over the limit", filler(32_769, `Text ${cite(f.k1)} `), prd(3))],
      edges: [derived("p", f.k1)],
    });
    expect(over.status).toBe("returned");
    const claim = await f.submit({
      nodes: [
        { type: "claim", title: "Nine kilobyte claim", body: "y".repeat(9000), provenance: source },
      ],
    });
    expect(claim.status).toBe("returned");
    const claimOk = await f.submit({
      nodes: [
        {
          type: "claim",
          title: "Eight kilobyte claim",
          body: "y".repeat(8192),
          provenance: source,
        },
      ],
    });
    expect(claimOk.status).toBe("applied");
    // The database enforces the same limits.
    const pageId = twenty.nodeIds[0]!;
    await expect(
      w.owner.query(
        "INSERT INTO graph_nodes(project_id,id,revision,type,title,body,aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision) SELECT project_id,id,revision+1,'claim',title,repeat('z',9000),aliases,namespace,properties,derivation,lifecycle,created_by,contribution_id,graph_revision FROM graph_nodes WHERE id=$1",
        [pageId],
      ),
    ).rejects.toThrow(/graph_nodes_body_check/);
  });

  it("rejects bad properties", async () => {
    const f = await fixture();
    const body = `Fact. ${cite(f.k1)}`;
    for (const props of [
      { order: 1 },
      { document: "Bad Slug", order: 1 },
      { document: "architecture", order: 1 },
      { document: "prd" },
      { document: "prd", order: 1.5 },
      { document: "prd", order: 1, overview: "yes" },
    ]) {
      const r = await f.submit({
        nodes: [page("Bad properties page", body, props)],
        edges: [derived("p", f.k1)],
      });
      expect(codes(r)).toContain("INVALID_DOCUMENT_PAGE");
    }
    const ok = await f.submit({
      nodes: [
        page("Architecture overview", body, {
          document: "architecture",
          documentTitle: "Architecture",
          order: 1,
        }),
      ],
      edges: [derived("p", f.k1)],
    });
    expect(ok.status).toBe("applied");
  });

  it("rejects citations to missing, other-project, withdrawn or page nodes, and non-UUID tokens", async () => {
    const f = await fixture();
    const other = await fixture();
    const existing = await validPage(f);
    const withdrawn = await f.submit({
      nodes: [{ type: "claim", title: "Retired statement", body: "r", provenance: source }],
    });
    const gone = await f.submit({
      revisions: [
        {
          nodeId: withdrawn.nodeIds[0],
          expectedRevision: 1,
          lifecycle: "withdrawn",
          reason: "wrong",
          provenance: source,
        },
      ],
    });
    expect(gone.status).toBe("applied");
    const bad: [string, string][] = [
      [newId(), "missing"],
      [other.k1, "other project"],
      [withdrawn.nodeIds[0]!, "withdrawn"],
      [existing, "page"],
    ];
    for (const [id, label] of bad) {
      const r = await f.submit({
        nodes: [page(`Citing ${label}`, `Claim. ${cite(id)}`, prd(5))],
      });
      expect(codes(r), label).toContain("INVALID_CITATION");
      expect(r.status).toBe("returned");
    }
    const token = await f.submit({
      nodes: [page("Citing a draft", "Claim. [[cite:draft]]", prd(6))],
    });
    expect(codes(token)).toContain("INVALID_CITATION");
    // A rejected page applies nothing, not even valid siblings.
    const mixed = await f.submit({
      nodes: [
        { type: "claim", title: "Sibling that must not land", body: "s", provenance: source },
        page("Citing missing again", `Claim. ${cite(newId())}`, prd(7)),
      ],
    });
    expect(mixed.status).toBe("returned");
    expect(mixed.nodeIds).toEqual([]);
  });

  it("rejects edges that point at a page unless part_of from another page", async () => {
    const f = await fixture();
    const top = await validPage(f);
    const fromClaim = await f.submit({
      edges: [{ type: "supports", from: f.k1, to: top, provenance: source }],
    });
    expect(codes(fromClaim)).toContain("INVALID_RELATION");
    const mention = await f.submit({
      edges: [{ type: "mentions", from: f.k2, to: top, provenance: source }],
    });
    expect(codes(mention)).toContain("INVALID_RELATION");
    const partOfClaim = await f.submit({
      edges: [{ type: "part_of", from: f.k1, to: top, provenance: source }],
    });
    expect(codes(partOfClaim)).toContain("INVALID_RELATION");
    const pageToPage = await f.submit({
      nodes: [page("Derived from a page", `Fact. ${cite(f.k1)}`, prd(2))],
      edges: [derived("p", f.k1), derived("p", top)],
    });
    expect(codes(pageToPage)).toContain("INVALID_RELATION");
    const sub = await f.submit({
      nodes: [page("Requirements subpage", `Fact. ${cite(f.k1)}`, prd(1))],
      edges: [derived("p", f.k1), { type: "part_of", from: "p", to: top, provenance: source }],
    });
    expect(sub.status).toBe("applied");
    expect(warned(sub)).toEqual([]);
  });

  it("rejects a subpage of a subpage, in one contribution or across two", async () => {
    const f = await fixture();
    const top = await validPage(f);
    const body = `Fact. ${cite(f.k1)}`;
    const child = await f.submit({
      nodes: [page("Child page", body, prd(1))],
      edges: [derived("p", f.k1), { type: "part_of", from: "p", to: top, provenance: source }],
    });
    expect(child.status).toBe("applied");
    const grandchild = await f.submit({
      nodes: [page("Grandchild page", body, prd(1))],
      edges: [
        derived("p", f.k1),
        { type: "part_of", from: "p", to: child.nodeIds[0], provenance: source },
      ],
    });
    expect(codes(grandchild)).toContain("INVALID_RELATION");
    // Making a parent a child of another page is the same depth violation.
    const reparent = await f.submit({
      nodes: [page("Another top page", body, prd(2))],
      edges: [derived("p", f.k1), { type: "part_of", from: top, to: "p", provenance: source }],
    });
    expect(codes(reparent)).toContain("INVALID_RELATION");
    const chain = await f.submit({
      nodes: [
        page("Chain top", body, prd(3), "a"),
        page("Chain middle", body, prd(4), "b"),
        page("Chain bottom", body, prd(5), "c"),
      ],
      edges: [
        derived("a", f.k1),
        derived("b", f.k1),
        derived("c", f.k1),
        { type: "part_of", from: "b", to: "a", provenance: source },
        { type: "part_of", from: "c", to: "b", provenance: source },
      ],
    });
    expect(codes(chain)).toContain("INVALID_RELATION");
  });

  it("warns UNCITED_PARAGRAPH, CITATION_EDGE_MISSING and ORPHAN_NODE without blocking", async () => {
    const f = await fixture();
    const r = await f.submit({
      nodes: [
        page(
          "Loose page",
          `## Heading\n\nA stated fact with no source.\n\n- list items are not checked\n\nCited. ${cite(f.k1)}`,
          prd(1),
        ),
      ],
    });
    expect(r.status).toBe("applied");
    expect(warned(r).sort()).toEqual(
      ["CITATION_EDGE_MISSING", "ORPHAN_NODE", "UNCITED_PARAGRAPH"].sort(),
    );
    const edgeAdded = await f.submit({
      nodes: [page("Linked page", `Cited. ${cite(f.k2)}`, prd(2))],
      edges: [derived("p", f.k2)],
    });
    expect(edgeAdded.warnings).toEqual([]);
    // An existing derived_from edge satisfies the rule for a later revision.
    const id = r.nodeIds[0]!;
    const edge = await f.submit({ edges: [derived(id, f.k1)] });
    expect(edge.status).toBe("applied");
    const revised = await f.submit({
      revisions: [
        {
          nodeId: id,
          expectedRevision: 1,
          body: `Cited again. ${cite(f.k1)}`,
          provenance: source,
        },
      ],
    });
    expect(revised.status).toBe("applied");
    expect(revised.warnings).toEqual([]);
  });

  it("warns DOCUMENT_PAGE_CAP beyond 8 top-level pages and 8 subpages", async () => {
    const f = await fixture();
    const words = [
      "Aurora",
      "Basalt",
      "Cobalt",
      "Dahlia",
      "Ember",
      "Fjord",
      "Garnet",
      "Harbor",
      "Indigo",
    ];
    const body = `Fact. ${cite(f.k1)}`;
    const nodes = words.map((x, i) => page(`${x} page`, body, prd(i), `p${String(i)}`));
    const edges = words.map((_, i) => derived(`p${String(i)}`, f.k1));
    const r = await f.submit({ nodes: nodes.slice(0, 8), edges: edges.slice(0, 8) });
    expect(r.warnings).toEqual([]);
    const ninth = await f.submit({ nodes: [nodes[8]!], edges: [edges[8]!] });
    expect(ninth.status).toBe("applied");
    expect(warned(ninth)).toEqual(["DOCUMENT_PAGE_CAP"]);
    // Nine subpages under one parent.
    const parent = r.nodeIds[0]!;
    const subs = words.map((x, i) => page(`${x} subpage`, body, prd(i), `s${String(i)}`));
    const subEdges = words.flatMap((_, i) => [
      derived(`s${String(i)}`, f.k1),
      { type: "part_of", from: `s${String(i)}`, to: parent, provenance: source },
    ]);
    const nine = await f.submit({ nodes: subs, edges: subEdges });
    expect(nine.status).toBe("applied");
    // One warning for the 9 subpages, one because the document still has 9 top-level pages.
    expect(nine.warnings.filter((x) => /subpages/.test(x.message))).toHaveLength(1);
    expect(warned(nine)).toEqual(["DOCUMENT_PAGE_CAP", "DOCUMENT_PAGE_CAP"]);
  });

  it("re-validates a revised body and leaves withdrawals alone", async () => {
    const f = await fixture();
    const id = await validPage(f);
    const bad = await f.submit({
      revisions: [
        {
          nodeId: id,
          expectedRevision: 1,
          body: `Now wrong. ${cite(newId())}`,
          provenance: source,
        },
      ],
    });
    expect(codes(bad)).toContain("INVALID_CITATION");
    const noOrder = await f.submit({
      revisions: [
        { nodeId: id, expectedRevision: 1, properties: { document: "prd" }, provenance: source },
      ],
    });
    expect(codes(noOrder)).toContain("INVALID_DOCUMENT_PAGE");
    const asClaim = await f.submit({
      revisions: [
        { nodeId: id, expectedRevision: 1, body: `Fine. ${cite(f.k1)}`, provenance: source },
      ],
    });
    expect(asClaim.status).toBe("applied");
    const withdraw = await f.submit({
      revisions: [
        {
          nodeId: id,
          expectedRevision: 2,
          lifecycle: "withdrawn",
          reason: "no longer fits",
          provenance: source,
        },
      ],
    });
    expect(withdraw.status).toBe("applied");
  });
});

describe("document_page: default read exclusion", () => {
  it("hides pages from default search, listings and traversals; layers documents includes them", async () => {
    const f = await fixture();
    const id = await validPage(f, "Pelican guide for readers");
    const read = (q: Record<string, unknown>) => f.reader.queryGraph(f.principal, f.project, q);
    const ids = (r: { nodes: { id: string }[] }) => r.nodes.map((n) => n.id);

    expect(ids(await read({ text: "Pelican" }))).not.toContain(id);
    expect(ids(await read({}))).not.toContain(id);
    expect(ids(await read({ nodeId: f.k1, depth: 1 }))).not.toContain(id);
    expect(ids(await read({ layers: ["research"] }))).not.toContain(id);
    const explicit = await read({ layers: ["documents"] });
    expect(ids(explicit)).toEqual([id]);
    expect(ids(await read({ text: "Pelican", layers: ["documents"] }))).toEqual([id]);
    const around = await read({ nodeId: f.k1, depth: 1, layers: ["documents", "research"] });
    expect(ids(around)).toEqual(expect.arrayContaining([id, f.k1]));
    const edges = await read({ layers: ["documents"], incidentEdges: true });
    expect(edges.edges.some((e) => e.type === "derived_from" && e.from === id)).toBe(true);
    // Excluded pages also drop out of the edge list of a default read.
    expect((await read({ nodeId: f.k1, depth: 1 })).edges.every((e) => e.from !== id)).toBe(true);

    // The MCP text-search default (knowledge layers) and an explicit documents scope.
    const viaMcp = (q: Record<string, unknown>) =>
      searchGraph((query) => f.reader.queryGraph(f.principal, f.project, query), q);
    expect(ids(await viaMcp({ text: "Pelican" }))).not.toContain(id);
    expect(ids(await viaMcp({ text: "Pelican", layers: ["documents"] }))).toEqual([id]);
  });
});
