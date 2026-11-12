/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import { reconcile, BATCH_ITEMS, type ContextApi } from "../../packages/code-context/src/api.js";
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
function countingApi(stored: { ns: NodeInput[]; other: NodeInput[] }) {
  const counts = { reads: 0, submits: 0, byKeyLookups: 0 };
  const withMeta = (n: NodeInput, i: number) => ({
    ...n,
    id: `id-${n.clientKey}-${String(i)}`,
    revision: 1,
    lifecycle: "active",
  });
  const pages = (n: number) => Math.max(1, Math.ceil(n / PAGE));
  const api = {
    nodeEdges: async () => [],
    allEdges: async () => {
      counts.reads++;
      return [];
    },
    all: async (filters: Record<string, string>) => {
      let list: NodeInput[];
      if (filters.client_key) {
        counts.byKeyLookups++;
        list = [...stored.ns, ...stored.other].filter((n) => n.clientKey === filters.client_key);
      } else list = filters.namespace ? stored.ns : [...stored.ns, ...stored.other];
      counts.reads += pages(list.length);
      return { nodes: list.map(withMeta), edges: [], revision: 1, truncated: false };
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
  return { api, counts };
}
const snapshot = (n: number): Snapshot => ({
  nodes: Array.from({ length: n }, (_, i) => node(`k${String(i)}`)),
  edges: [],
});

describe("sync scale", () => {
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
    await reconcile(api, snapshot(10), "ns");
    expect(counts.byKeyLookups).toBe(0);
    // 5 found (revised or untouched), 5 fresh
    expect(counts.submits).toBe(1);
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
