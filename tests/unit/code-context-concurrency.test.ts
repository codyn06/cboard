/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import { reconcile, pool, BATCH_ITEMS, ContextApi } from "../../packages/code-context/src/api.js";
import type { Contribution, NodeInput, Snapshot } from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

const provenance = [
  { kind: "repo" as const, repo: "r", commit: "c", path: "a.ts", startLine: 1, endLine: 1 },
];
const node = (key: string): NodeInput => ({
  clientKey: key,
  namespace: "ns",
  type: "symbol",
  title: key,
  body: "",
  properties: {},
  provenance,
  derivation: "extracted",
});
const snapshot = (n: number): Snapshot => {
  const nodes = Array.from({ length: n }, (_, i) => node(`k${String(i)}`));
  return {
    nodes,
    edges: nodes.slice(1).map(({ clientKey }) => ({
      type: "calls",
      from: "k0",
      to: clientKey,
      provenance,
      derivation: "extracted" as const,
      properties: {},
    })),
  };
};
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Fake server: each submit takes `delay` ms; tracks in-flight peak and the order of phases. */
function fakeApi(delay: number, failOn?: (body: Contribution) => boolean) {
  const log = { inFlight: 0, peak: 0, bodies: [] as Contribution[], started: [] as string[] };
  const api = withHeads({
    allEdges: async () => [],
    all: async () => ({ nodes: [], edges: [], revision: 1, truncated: false }),
    submit: async (body: Contribution) => {
      const phase = body.nodes.length ? "nodes" : body.edges.length ? "edges" : "other";
      log.started.push(phase);
      log.inFlight++;
      log.peak = Math.max(log.peak, log.inFlight);
      try {
        await sleep(delay);
        if (failOn?.(body)) throw new Error("boom");
        log.bodies.push(body);
        return {
          status: "applied",
          nodeIds: body.nodes.map((n) => `new-${n.clientKey}`),
          edgeIds: [],
          graphRevision: 2,
          conflicts: [],
        };
      } finally {
        log.inFlight--;
      }
    },
  }) as unknown as ContextApi;
  return { api, log };
}

describe("concurrent sync writes", () => {
  it("pool never exceeds the limit, keeps order and beats sequential time", async () => {
    let active = 0;
    let peak = 0;
    const started = Date.now();
    const out = await pool([1, 2, 3, 4, 5, 6], async (n) => {
      peak = Math.max(peak, ++active);
      await sleep(40);
      active--;
      return n * 2;
    });
    expect(out).toEqual([2, 4, 6, 8, 10, 12]);
    expect(peak).toBe(3);
    expect(Date.now() - started).toBeLessThan(6 * 40);
  });

  it("sends fewer requests, at most 3 in flight, faster than sequential", async () => {
    const n = 1000;
    const { api, log } = fakeApi(50);
    const started = Date.now();
    const result = await reconcile(api, snapshot(n), "ns");
    const elapsed = Date.now() - started;
    const nodeCalls = Math.ceil(n / BATCH_ITEMS);
    const edgeCalls = Math.ceil((n - 1) / 200);
    expect(nodeCalls).toBeLessThan(Math.ceil(n / 50)); // fewer than the old 50-item batches
    expect(result.contributions).toBe(nodeCalls + edgeCalls);
    expect(log.bodies).toHaveLength(nodeCalls + edgeCalls);
    expect(log.peak).toBeGreaterThan(1);
    expect(log.peak).toBeLessThanOrEqual(3);
    // sequential would take calls * 50ms; allow generous scheduler jitter
    expect(elapsed).toBeLessThan((nodeCalls + edgeCalls) * 50 * 0.8);
  });

  it("writes the same nodes and edges as a sequential run, nodes before edges", async () => {
    const snap = snapshot(450);
    const { api, log } = fakeApi(5);
    await reconcile(api, snap, "ns");
    const lastNode = log.started.lastIndexOf("nodes");
    expect(log.started.indexOf("edges")).toBeGreaterThan(lastNode);
    const keys = log.bodies.flatMap((b) => b.nodes.map((x) => x.clientKey));
    expect(keys.sort()).toEqual(snap.nodes.map((x) => x.clientKey).sort());
    const to = log.bodies.flatMap((b) => b.edges.map((e) => e.to));
    expect(to.sort()).toEqual(snap.edges.map((e) => `new-${e.to}`).sort());
    expect(new Set(log.bodies.map((b) => b.contributionId)).size).toBe(log.bodies.length);
  });

  it("stops after a failed batch: in-flight finish, later batches and phases never start", async () => {
    let seen = 0;
    const { api, log } = fakeApi(20, (b) => b.nodes.length > 0 && ++seen === 2);
    await expect(reconcile(api, snapshot(2000), "ns")).rejects.toThrow("boom");
    expect(log.started.filter((p) => p === "edges")).toHaveLength(0);
    expect(log.started.length).toBeLessThan(Math.ceil(2000 / BATCH_ITEMS));
    expect(log.inFlight).toBe(0);
  });
});
