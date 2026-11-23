/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect, vi, afterEach } from "vitest";
import { reconcile, BATCH_ITEMS, ContextApi } from "../../packages/code-context/src/api.js";
import type { Contribution, NodeInput, Snapshot } from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

const provenance = [
  { kind: "repo" as const, repo: "r", commit: "c", path: "a.ts", startLine: 1, endLine: 1 },
];
const node = (key: string, namespace = "ns"): NodeInput => ({
  clientKey: key,
  namespace,
  type: "symbol",
  title: key,
  body: "",
  properties: {},
  provenance,
  derivation: "extracted",
});
const PAGE = 300;

/** Counts REST read requests the way ContextApi.all/allEdges page them (300 per request). */
function countingApi(
  stored: { ns: NodeInput[]; other: NodeInput[] },
  inactive = new Set<string>(),
) {
  const counts = { reads: 0, submits: 0, byKeyLookups: 0 };
  const requests: Record<string, string>[] = [];
  const edgeRequests: string[] = [];
  const withMeta = (n: NodeInput, i: number) => ({
    ...n,
    id: `id-${n.clientKey}-${String(i)}`,
    revision: 1,
    lifecycle: inactive.has(n.clientKey) ? "superseded" : "active",
  });
  const pages = (n: number) => Math.max(1, Math.ceil(n / PAGE));
  const api = withHeads({
    nodeEdges: async () => [],
    allEdges: async (namespace: string) => {
      edgeRequests.push(namespace);
      counts.reads++;
      return [];
    },
    all: async (filters: Record<string, string>) => {
      requests.push(filters);
      let list: NodeInput[];
      if (filters.client_key) {
        counts.byKeyLookups++;
        list = [...stored.ns, ...stored.other].filter((n) => n.clientKey === filters.client_key);
      } else list = filters.namespace ? stored.ns : [...stored.ns, ...stored.other];
      let nodes = list.map(withMeta);
      if (filters.include_inactive !== "true")
        nodes = nodes.filter((n) => n.lifecycle === "active");
      counts.reads += pages(nodes.length);
      return { nodes, edges: [], revision: 1, truncated: false };
    },
    submit: async (body: Contribution) => {
      counts.submits++;
      return {
        status: "applied",
        nodeIds: body.nodes.map((n) => `new-${n.clientKey}`),
        edgeIds: [],
        graphRevision: 2,
        conflicts: [],
      };
    },
  }) as unknown as ContextApi;
  return { api, counts, requests, edgeRequests };
}
const snapshot = (n: number): Snapshot => ({
  nodes: Array.from({ length: n }, (_, i) => node(`k${String(i)}`)),
  edges: [],
});

afterEach(() => vi.unstubAllGlobals());

describe("sync scale", () => {
  it("allEdges requests only active edges", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (url: string) => {
      urls.push(url);
      return Response.json({ edges: [], truncated: false, revision: 1 });
    });
    const api = new ContextApi("http://127.0.0.1:1", "11111111-1111-1111-1111-111111111111", "t");
    await api.allEdges("ns");
    expect(urls).toHaveLength(1);
    expect(urls[0]).toContain("/edges?");
    expect(urls[0]).not.toContain("include_inactive");
  });
  it.each([100, 1000, 3000])(
    "first sync of %i nodes makes a bounded number of reads",
    async (n) => {
      const { api, counts } = countingApi({ ns: [], other: [] });
      await reconcile(api, snapshot(n), "ns");
      expect(counts.byKeyLookups).toBe(0);
      // namespace read + one project scan + edge read, independent of n (empty graph: 1 page each)
      expect(counts.reads).toBe(3);
      expect(counts.submits).toBe(Math.ceil(n / BATCH_ITEMS));
    },
  );
  it("still finds nodes that exist outside the namespace, without per-node lookups", async () => {
    const outside = Array.from({ length: 5 }, (_, i) => node(`k${String(i)}`, "other"));
    const { api, counts } = countingApi({ ns: [], other: outside });
    await reconcile(api, snapshot(BATCH_ITEMS + 10), "ns");
    expect(counts.byKeyLookups).toBe(0);
    // 5 found (untouched), BATCH_ITEMS + 5 fresh
    expect(counts.submits).toBe(2);
  });
  it("adopts a legacy node outside the namespace through a per-key lookup", async () => {
    const { api, counts } = countingApi({ ns: [], other: [node("k0", "other")] });
    await reconcile(api, snapshot(2), "ns");
    expect(counts.byKeyLookups).toBe(2);
    expect(counts.submits).toBe(1); // only k1 is new; k0 is adopted unchanged
  });
  it("looks up each absent key once with at most five reads in flight", async () => {
    const { api, counts, requests } = countingApi({ ns: [], other: [] });
    const all = api.all.bind(api);
    let active = 0;
    let peak = 0;
    api.all = async (filters) => {
      if (!filters.client_key) return all(filters);
      peak = Math.max(peak, ++active);
      try {
        await Promise.resolve();
        return await all(filters);
      } finally {
        active--;
      }
    };

    await reconcile(api, snapshot(12), "ns");

    expect(peak).toBe(5);
    expect(counts.reads).toBe(14); // namespace, 12 key reads and edges
    expect(requests.filter((r) => r.client_key)).toEqual(
      snapshot(12).nodes.map(({ clientKey }) => ({
        client_key: clientKey,
        include_inactive: "true",
      })),
    );
  });
  it("revives a superseded node of the namespace instead of duplicating it", async () => {
    const { api, requests } = countingApi(
      { ns: [node("k0"), node("k1")], other: [] },
      new Set(["k1"]),
    );
    const submitted: Contribution[] = [];
    const submit = api.submit.bind(api);
    api.submit = async (body) => (submitted.push(body), submit(body));
    await reconcile(api, snapshot(2), "ns");
    expect(requests.some((r) => r.client_key === "k1" && r.include_inactive === "true")).toBe(true);
    expect(submitted.flatMap((b) => b.nodes)).toHaveLength(0);
    expect(submitted.flatMap((b) => b.revisions).map((r) => r.lifecycle)).toEqual(["active"]);
  });
  it("prefers the match inside the namespace over a legacy outside copy", async () => {
    const { api } = countingApi(
      { ns: [node("k0")], other: [node("k0", "other")] },
      new Set(["k0"]),
    );
    const submitted: Contribution[] = [];
    const submit = api.submit.bind(api);
    api.submit = async (body) => (submitted.push(body), submit(body));
    await reconcile(api, snapshot(1), "ns");
    expect(submitted.flatMap((b) => b.revisions)).toHaveLength(1);
  });
  it("a steady-state resync sends no include_inactive request", async () => {
    const { api, requests, edgeRequests } = countingApi({ ns: snapshot(100).nodes, other: [] });
    await reconcile(api, snapshot(100), "ns");
    expect(requests).toHaveLength(1);
    expect(requests.some((r) => "include_inactive" in r)).toBe(false);
    expect(edgeRequests).toEqual(["ns"]);
  });
  it("falls back to the bulk types scan above the per-key lookup limit", async () => {
    const small = countingApi({ ns: [], other: [] });
    await reconcile(small.api, snapshot(50), "ns");
    expect(small.counts.byKeyLookups).toBe(50);
    const big = countingApi({ ns: [], other: [] });
    await reconcile(big.api, snapshot(51), "ns");
    expect(big.counts.byKeyLookups).toBe(0);
    expect(big.requests.filter((r) => r.types && r.include_inactive === "true")).toHaveLength(1);
  });
  it("rejects an ambiguous client key found outside the namespace", async () => {
    const dup = [node("k0", "a"), node("k0", "b")];
    const { api } = countingApi({ ns: [], other: dup });
    await expect(reconcile(api, snapshot(1), "ns")).rejects.toThrow("Ambiguous client key k0");
  });
  it("an unchanged re-sync submits nothing and skips the project scan", async () => {
    const stored = snapshot(1000).nodes;
    const { api, counts } = countingApi({ ns: stored, other: [] });
    expect((await reconcile(api, snapshot(1000), "ns")).contributions).toBe(0);
    expect(counts.submits).toBe(0);
    expect(counts.reads).toBe(Math.ceil(1000 / PAGE) + 1);
  });
  it("reduces cold relationship writes without changing endpoints or the contribution size limit", async () => {
    const next = snapshot(421);
    next.edges = next.nodes.slice(1).map(({ clientKey }) => ({
      type: "calls",
      from: "k0",
      to: clientKey,
      provenance,
      derivation: "extracted",
      properties: { resolution: "fixture" },
    }));
    const { api } = countingApi({ ns: next.nodes, other: [] });
    const submit = api.submit.bind(api);
    const writes: Contribution[] = [];
    api.submit = async (body) => {
      writes.push(body);
      return submit(body);
    };

    const result = await reconcile(api, next, "ns");

    expect(result.contributions).toBe(3); // nine requests with the old 50-item cap
    expect(writes.map(({ edges }) => edges.length)).toEqual([200, 200, 20]);
    for (const write of writes)
      expect(Buffer.byteLength(JSON.stringify(write))).toBeLessThanOrEqual(180_000);
    expect(writes.flatMap(({ edges }) => edges)).toEqual(
      next.edges.map((edge, i) => ({
        ...edge,
        from: "id-k0-0",
        to: `id-k${String(i + 1)}-${String(i + 1)}`,
        properties: { resolution: "fixture", contextNamespace: "ns" },
      })),
    );
  });
});

describe("commit-only provenance churn (#145)", () => {
  const [base] = provenance as [(typeof provenance)[number]];
  const at = (commit: string, startLine = 1) => [{ ...base, commit, startLine }];
  const make = (key: string, type: string, commit: string, extra: Partial<NodeInput> = {}) => ({
    ...node(key),
    type,
    provenance: at(commit),
    ...extra,
  });
  const snap = (commit: string, extra: Partial<NodeInput> = {}): Snapshot => ({
    nodes: [make("repo", "repository", commit), make("sym", "symbol", commit, extra)],
    edges: [
      {
        type: "references",
        from: "repo",
        to: "sym",
        provenance: at(commit),
        derivation: "extracted",
        properties: {},
      },
    ],
  });
  async function resync(stored: Snapshot, next: Snapshot) {
    const submitted: Contribution[] = [];
    const ids = new Map(stored.nodes.map((n) => [n.clientKey, `id-${n.clientKey}`]));
    const api = withHeads({
      all: async () => ({
        nodes: stored.nodes.map((n) => ({
          ...n,
          id: ids.get(n.clientKey),
          revision: 1,
          lifecycle: "active",
        })),
        edges: [],
        revision: 1,
        truncated: false,
      }),
      allEdges: async () =>
        stored.edges.map((e, i) => ({
          ...e,
          from: ids.get(e.from),
          to: ids.get(e.to),
          id: `e${String(i)}`,
          revision: 1,
          lifecycle: "active",
          properties: { ...e.properties, contextNamespace: "ns" },
        })),
      submit: async (body: Contribution) => (
        submitted.push(body),
        { status: "applied", nodeIds: [], edgeIds: [], graphRevision: 2, conflicts: [] }
      ),
    }) as unknown as ContextApi;
    await reconcile(api, next, "ns");
    return {
      revised: submitted.flatMap((b) => b.revisions),
      edgeRevisions: submitted.flatMap((b) => b.edgeRevisions),
    };
  }
  it("a new commit with identical content revises only the repository node", async () => {
    const { revised, edgeRevisions } = await resync(snap("c1"), snap("c2"));
    expect(revised.map((r) => r.nodeId)).toEqual(["id-repo"]);
    expect(revised[0]?.provenance[0]?.commit).toBe("c2");
    expect(edgeRevisions).toEqual([]);
  });
  it("a changed body or line range still revises, with the new commit", async () => {
    const body = await resync(snap("c1"), snap("c2", { body: "x" }));
    expect(body.revised.map((r) => r.nodeId).sort()).toEqual(["id-repo", "id-sym"]);
    const next = snap("c2");
    next.nodes = [
      make("repo", "repository", "c2"),
      make("sym", "symbol", "c2", { provenance: at("c2", 5) }),
    ];
    const lines = await resync(snap("c1"), next);
    const sym = lines.revised.find((r) => r.nodeId === "id-sym");
    expect(sym?.provenance[0]).toMatchObject({ commit: "c2", startLine: 5 });
  });
  it("an edge whose provenance differs only by commit is not updated", async () => {
    expect((await resync(snap("c1"), snap("c2"))).edgeRevisions).toEqual([]);
  });
  it("an edge with changed lines is updated", async () => {
    const next = snap("c2");
    next.edges = next.edges.map((e) => ({ ...e, provenance: at("c2", 9) }));
    const { edgeRevisions } = await resync(snap("c1"), next);
    expect(edgeRevisions).toHaveLength(1);
    expect(edgeRevisions[0]?.provenance[0]).toMatchObject({ commit: "c2", startLine: 9 });
  });
  it("url provenance changes are detected and do not crash", async () => {
    const url = (ref: string) => [{ kind: "url", ref }] as unknown as NodeInput["provenance"];
    const a: Snapshot = { nodes: [make("i", "issue", "c", { provenance: url("u1") })], edges: [] };
    expect((await resync(a, a)).revised).toEqual([]);
    const b: Snapshot = { nodes: [make("i", "issue", "c", { provenance: url("u2") })], edges: [] };
    expect((await resync(a, b)).revised).toHaveLength(1);
  });
});
