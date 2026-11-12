/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect, vi, afterEach } from "vitest";
import { reconcile, BATCH_ITEMS, ContextApi } from "../../packages/code-context/src/api.js";
import type { Contribution, NodeInput, Snapshot } from "../../packages/code-context/src/model.js";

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
  const api = {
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
  } as unknown as ContextApi;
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
      return Response.json({ edges: [], truncated: false });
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
    await reconcile(api, snapshot(60), "ns");
    expect(counts.byKeyLookups).toBe(0);
    // 5 found (untouched), 55 fresh
    expect(counts.submits).toBe(2);
  });
  it("adopts a legacy node outside the namespace through a per-key lookup", async () => {
    const { api, counts } = countingApi({ ns: [], other: [node("k0", "other")] });
    await reconcile(api, snapshot(2), "ns");
    expect(counts.byKeyLookups).toBe(2);
    expect(counts.submits).toBe(1); // only k1 is new; k0 is adopted unchanged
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
});
