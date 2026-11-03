/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/restrict-template-expressions, @typescript-eslint/no-non-null-assertion, @typescript-eslint/no-unsafe-argument -- test code reads untyped JSON responses */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { submitContribution } from "../server/contributions";
import { SEED_IDS, SEED_TOKENS } from "../server/seed";
import { api, startServer, type TestServer } from "./helpers";

let srv: TestServer;
beforeAll(async () => {
  srv = await startServer();
});
afterAll(async () => {
  await srv.close();
});

const P = SEED_IDS.privateProject;
const TOKEN = SEED_TOKENS.private;
const contribute = (body: unknown, token = TOKEN, project = P) =>
  api(srv, `/api/projects/${project}/contributions`, { token, body });

describe("graph boundary", () => {
  it("5. humans cannot write graph nodes (route and function)", async () => {
    for (const user of ["dana", "marco", "riya"]) {
      const r = await api(srv, `/api/projects/${P}/graph/nodes`, {
        user,
        body: { type: "claim", title: "x" },
      });
      expect(r.status).toBe(403);
      expect(r.json.error.code).toBe("HUMANS_CANNOT_WRITE_GRAPH");
    }
    const viaContrib = await api(srv, `/api/projects/${P}/contributions`, {
      user: "dana",
      body: { nodes: [{ type: "claim", title: "human claim" }] },
    });
    expect(viaContrib.status).toBe(403);
    expect(viaContrib.json.error.code).toBe("HUMANS_CANNOT_WRITE_GRAPH");
    const before = srv.store.nodesOf(P).length;
    expect(() =>
      submitContribution(srv.store, { kind: "human", userId: "dana" }, P, {
        nodes: [{ type: "claim", title: "h" }],
      }),
    ).toThrow(/Humans cannot/);
    expect(srv.store.nodesOf(P).length).toBe(before);
    const anon = await api(srv, `/api/projects/${SEED_IDS.publicProject}/contributions`, {
      body: { nodes: [] },
    });
    expect(anon.status).toBe(401);
  });
});

describe("contributions", () => {
  it("6. rejects a conflicting contribution whole, then applies the corrected one", async () => {
    const before = srv.store.nodesOf(P).length;
    const bad = await contribute({
      contributionId: "t-1",
      nodes: [
        {
          ref: "a",
          type: "claim",
          title: "  Researchers prefer VOICE memos over typing in the field. ",
        },
        { ref: "b", type: "claim", title: "A brand new valid claim" },
      ],
      edges: [{ type: "supports", from: "b", to: "a" }],
    });
    expect(bad.status).toBe(200);
    expect(bad.json.status).toBe("returned");
    expect(bad.json.conflicts).toHaveLength(1);
    expect(bad.json.conflicts[0]).toMatchObject({ code: "DUPLICATE_ENTITY", path: "nodes[0]" });
    expect(bad.json.conflicts[0].existing.title).toMatch(/voice memos/);
    expect(srv.store.nodesOf(P).length).toBe(before);
    expect(srv.store.nodesOf(P).some((n) => n.title === "A brand new valid claim")).toBe(false);

    const existing = bad.json.conflicts[0].existing.id as string;
    const good = await contribute({
      contributionId: "t-2",
      summary: "corrected",
      nodes: [
        {
          ref: "b",
          type: "claim",
          title: "A brand new valid claim",
          provenance: [{ kind: "url", ref: "https://x.test" }],
        },
      ],
      edges: [{ type: "supports", from: "b", to: existing }],
    });
    expect(good.json.status).toBe("applied");
    const id = good.json.createdNodeIds.b as string;
    const node = (await api(srv, `/api/graph/nodes/${id}`, { user: "dana" })).json;
    expect(node.node).toMatchObject({
      revision: 1,
      layer: "research",
      createdBy: { label: "Claude Code (seed)" },
    });
    expect(node.node.provenance.at(-1)).toEqual({ kind: "contribution", ref: "t-2" });
    expect(node.edges).toHaveLength(1);
    expect(node.edges[0].otherId).toBe(existing);
    expect(srv.store.nodesOf(P).length).toBe(before + 1);
  });

  it("detects duplicates within a batch and via aliases, per type", async () => {
    const dup = await contribute({
      nodes: [
        { type: "idea", title: "Totally Original Idea!" },
        { type: "idea", title: "totally original idea", aliases: [] },
        { type: "claim", title: "Totally original idea" },
      ],
    });
    expect(dup.json.conflicts.map((c: any) => `${c.code}@${c.path}`)).toEqual([
      "DUPLICATE_ENTITY@nodes[1]",
    ]);
    const alias = await contribute({
      nodes: [
        {
          type: "idea",
          title: "Something else",
          aliases: ["Photo-first capture with later annotation"],
        },
      ],
    });
    expect(alias.json.conflicts[0].code).toBe("DUPLICATE_ENTITY");
  });

  it("returns stale revision, invalid relation, missing endpoint, schema, invalid type, too large", async () => {
    const q = srv.store.nodesOf(P).find((n) => n.type === "question")!;
    const stale = await contribute({
      revisions: [{ nodeId: q.id, expectedRevision: 7, body: "x" }],
    });
    expect(stale.json.conflicts[0]).toMatchObject({ code: "STALE_REVISION", path: "revisions[0]" });
    expect(stale.json.conflicts[0].existing.revision).toBe(1);

    const rel = await contribute({
      nodes: [{ ref: "z", type: "idea", title: "Rel test idea" }],
      edges: [
        { type: "likes", from: "z", to: q.id },
        { type: "supports", from: "z", to: "n_doesnotexist" },
      ],
    });
    expect(rel.json.conflicts.map((c: any) => c.code)).toEqual([
      "INVALID_RELATION",
      "MISSING_ENDPOINT",
    ]);

    const misc = await contribute({
      nodes: [
        { type: "banana", title: "x" },
        { type: "idea" },
        { type: "idea", title: "Big", body: "x".repeat(9000) },
      ],
    });
    expect(misc.json.conflicts.map((c: any) => c.code).sort()).toEqual([
      "INVALID_TYPE",
      "SCHEMA",
      "TOO_LARGE",
    ]);

    const big = await contribute({
      nodes: Array.from({ length: 201 }, (_, i) => ({ type: "idea", title: `bulk ${String(i)}` })),
    });
    expect(big.json.conflicts[0].code).toBe("TOO_LARGE");

    const ok = await contribute({
      revisions: [{ nodeId: q.id, expectedRevision: 1, body: "Updated body" }],
    });
    expect(ok.json.status).toBe("applied");
    expect(srv.store.state.nodes[q.id]).toMatchObject({ revision: 2, body: "Updated body" });
    const again = await contribute({
      revisions: [{ nodeId: q.id, expectedRevision: 1, body: "again" }],
    });
    expect(again.json.status).toBe("returned");
  });

  it("is idempotent per contributionId and exposes status and activity", async () => {
    const body = {
      contributionId: "idem-1",
      summary: "once",
      nodes: [{ type: "idea", title: "Idempotent idea" }],
    };
    const a = await contribute(body);
    const b = await contribute(body);
    expect(b.json).toEqual(a.json);
    expect(srv.store.nodesOf(P).filter((n) => n.title === "Idempotent idea")).toHaveLength(1);
    const st = await api(srv, "/api/contributions/idem-1", { token: TOKEN });
    expect(st.json.status).toBe("applied");
    const act = (await api(srv, `/api/projects/${P}/activity`, { user: "riya" })).json.activity;
    expect(act.find((x: any) => x.contributionId === "idem-1")).toMatchObject({
      status: "applied",
      agentLabel: "Claude Code (seed)",
    });
    expect(act.some((x: any) => x.status === "returned")).toBe(true);
  });
});

describe("views, registry, queries", () => {
  it("renders views with the structural-check disclaimer", async () => {
    const r = await api(srv, `/api/projects/${P}/views/research`, { user: "riya" });
    expect(r.json.markdown).toContain("Structurally checked, not verified.");
    const claims = r.json.sections.find((s: any) => s.heading === "Claims");
    const voice = claims.nodes.find((n: any) => /voice memos over typing/.test(n.title));
    expect(voice.related.map((x: any) => x.relation)).toContain("contradicts");
    const md = await api(srv, `/api/projects/${P}/views/handoff?format=md`, { user: "riya" });
    expect(md.text).toContain("#node:");
    expect((await api(srv, `/api/projects/${P}/views/plan`, { user: "riya" })).status).toBe(200);
    expect((await api(srv, `/api/projects/${P}/views/prd`, { user: "riya" })).status).toBe(200);
  });

  it("serves the registry with distinct shapes per type inside a layer", async () => {
    const r = (await api(srv, "/api/registry")).json;
    expect(r.relations.map((x: any) => x.type)).toContain("contradicts");
    for (const layer of r.layers) {
      const shapes = layer.nodeTypes.map((t: any) => t.shape);
      expect(new Set(shapes).size).toBe(shapes.length);
    }
  });

  it("queries the graph with text and neighbourhood filters", async () => {
    const r = (await api(srv, `/api/projects/${P}/graph?text=sqlite`, { user: "dana" })).json;
    expect(r.nodes.map((n: any) => n.type)).toEqual(["decision"]);
    const hood = (
      await api(srv, `/api/projects/${P}/graph?nodeId=${r.nodes[0].id}&depth=2`, { user: "dana" })
    ).json;
    expect(hood.nodes.length).toBeGreaterThan(1);
    expect(hood.edges.length).toBeGreaterThan(0);
  });
});
