/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture nodes are known to exist. */
/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import type { ContextApi } from "../../packages/code-context/src/api.js";
import {
  LINK_FILE_CAP,
  issuesSyncOptions,
  runIssuesSync,
  type ClosingPr,
  type ClosingPrSource,
  type GithubIssue,
} from "../../packages/code-context/src/issues.js";
import type {
  Contribution,
  RemoteEdge,
  RemoteNode,
} from "../../packages/code-context/src/model.js";

const REPO = "https://github.com/acme/widgets.git";
const CODE_NS = "code:abc";
const identity = { repo: REPO, namespace: CODE_NS };
const COMMIT = "a".repeat(40);

const node = (id: string, clientKey: string, namespace: string, type: string): RemoteNode => ({
  id,
  revision: 1,
  lifecycle: "active",
  clientKey,
  namespace,
  type,
  title: clientKey,
  body: "",
  properties: {},
  provenance: [{ kind: "repo", repo: REPO, commit: COMMIT, path: ".", startLine: 1, endLine: 1 }],
  derivation: "extracted",
});

/** In-memory graph that applies contributions (nodes, revisions, edges, edge revisions). */
function fakeGraph(files: string[]) {
  const nodes: RemoteNode[] = [
    node("repo-node", `${CODE_NS}:.`, CODE_NS, "repository"),
    ...files.map((p) => node(`file-${p}`, `${CODE_NS}:${p}`, CODE_NS, "file")),
  ];
  const edges: RemoteEdge[] = [];
  let seq = 0;
  const api = {
    nodeHeads: async (namespace: string) => ({
      rows: nodes.filter((n) => n.namespace === namespace && n.lifecycle === "active"),
      steady: false,
    }),
    all: async (filters: Record<string, string>) => ({
      nodes: nodes.filter(
        (n) =>
          (!filters.namespace || n.namespace === filters.namespace) &&
          (!filters.types || filters.types.split(",").includes(n.type)),
      ),
      edges: [],
      revision: 1,
      truncated: false,
    }),
    edgeHeads: async (namespace: string) =>
      edges.filter((e) => e.lifecycle === "active" && e.properties.contextNamespace === namespace),
    submit: async (body: Contribution) => {
      const nodeIds = body.nodes.map((n) => {
        const id = `n${String(++seq)}`;
        nodes.push({ ...n, id, revision: 1, lifecycle: "active" });
        return id;
      });
      for (const r of body.revisions) {
        const n = nodes.find((x) => x.id === r.nodeId)!;
        if (r.status !== undefined) n.status = r.status;
        if (r.properties) n.properties = r.properties;
        if (r.lifecycle) n.lifecycle = r.lifecycle;
        n.revision++;
      }
      for (const e of body.edges)
        edges.push({ ...e, id: `e${String(++seq)}`, revision: 1, lifecycle: "active" });
      for (const r of body.edgeRevisions) {
        const e = edges.find((x) => x.id === r.edgeId)!;
        e.lifecycle = r.lifecycle;
        e.revision++;
      }
      return { status: "applied", nodeIds, edgeIds: [], graphRevision: 2, conflicts: [] };
    },
  } as unknown as ContextApi;
  const links = () => edges.filter((e) => e.type === "implements" && e.lifecycle === "active");
  return { api, nodes, edges, links };
}

const closed = (n: number, extra: Partial<GithubIssue> = {}): GithubIssue => ({
  number: n,
  title: `Issue ${String(n)}`,
  state: "closed",
  html_url: `https://github.com/acme/widgets/issues/${String(n)}`,
  updated_at: "2026-11-01T00:00:00Z",
  ...extra,
});
const pr = (files: string[], extra: Partial<ClosingPr> = {}): ClosingPr => ({
  number: 7,
  merged: true,
  changedFiles: files.length,
  files,
  ...extra,
});

function setup(files: string[], byIssue: Record<number, ClosingPr[]>) {
  const g = fakeGraph(files);
  const calls: number[] = [];
  const closing: ClosingPrSource = async ({ issue, fileLimit }) => {
    calls.push(issue);
    expect(fileLimit).toBe(LINK_FILE_CAP);
    return byIssue[issue] ?? [];
  };
  const memory = new Map<string, string>();
  const store = {
    get: (k: string) => memory.get(k),
    set: (k: string, v: string) => void memory.set(k, v),
  };
  const run = (
    issues: GithubIssue[],
    options: { linkCode?: boolean; state?: "all" | "open" } = {},
  ) =>
    runIssuesSync(
      g.api,
      identity,
      async () => issues,
      { state: "all", ...options },
      { source: closing, store },
    );
  return { g, calls, run };
}

const pairs = (g: ReturnType<typeof fakeGraph>) =>
  g
    .links()
    .map((e) => [e.from, e.to])
    .map(([from, to]) => [
      g.nodes.find((n) => n.id === from)!.title,
      g.nodes.find((n) => n.id === to)!.clientKey,
    ])
    .sort();

describe("issues sync links issues to code", () => {
  it("attaches links to a hand-written node the sync adopted, on this and the next run", async () => {
    const { g, run } = setup(["a.ts"], { 1: [pr(["a.ts"])] });
    g.nodes.push({
      ...node("h1", "", "default", "open_issue"),
      title: "#1 Hand title",
      clientKey: "",
    });
    await run([closed(1)]);
    expect(g.links().map((e) => e.from)).toEqual(["h1"]);
    expect(g.nodes.filter((n) => n.type === "open_issue")).toHaveLength(1);
    const edges = g.edges.length;
    await run([closed(1)]);
    expect(g.edges).toHaveLength(edges);
    expect(g.links().map((e) => e.from)).toEqual(["h1"]);
  });

  it("links a closed issue to the files its merged PR changed, skipping files not in the snapshot", async () => {
    const { g, run } = setup(["a.ts", "b.ts"], { 1: [pr(["a.ts", "gone.ts"])] });
    const result = await run([closed(1)]);
    expect(pairs(g)).toEqual([["#1 Issue 1", "code:abc:a.ts"]]);
    expect(result).toMatchObject({ links: 1, linkRequests: 1, linkFailures: 0 });
    expect(g.links()[0]!.derivation).toBe("inferred");
  });

  it("ignores unmerged PRs, open issues and PRs over the cap", async () => {
    const many = Array.from({ length: LINK_FILE_CAP + 1 }, (_, i) => `f${String(i)}.ts`);
    const { g, calls, run } = setup(["a.ts", "b.ts", ...many], {
      1: [pr(["a.ts"], { merged: false })],
      2: [pr(many.slice(0, LINK_FILE_CAP), { changedFiles: LINK_FILE_CAP + 1 })],
      3: [pr(["b.ts"])],
    });
    await run([closed(1), closed(2), closed(3), closed(4, { state: "open" })]);
    expect(pairs(g)).toEqual([["#3 Issue 3", "code:abc:b.ts"]]);
    expect(calls).toEqual([1, 2, 3]);
  });

  it("links up to the cap when a PR changed exactly that many files", async () => {
    const files = Array.from({ length: LINK_FILE_CAP }, (_, i) => `f${String(i)}.ts`);
    const { g, run } = setup(files, { 1: [pr(files)] });
    await run([closed(1)]);
    expect(g.links()).toHaveLength(LINK_FILE_CAP);
  });

  it("is idempotent and asks GitHub again only for issues that changed", async () => {
    const { g, calls, run } = setup(["a.ts"], { 1: [pr(["a.ts"])], 2: [pr(["a.ts"])] });
    await run([closed(1), closed(2)]);
    const edges = g.edges.length;
    const again = await run([closed(1), closed(2)]);
    expect(again).toMatchObject({ contributions: 0, linkContributions: 0, linkRequests: 0 });
    expect(g.edges).toHaveLength(edges);
    expect(calls).toEqual([1, 2]);
    await run([closed(1), closed(2, { updated_at: "2026-11-02T00:00:00Z" })]);
    expect(calls).toEqual([1, 2, 2]);
    expect(g.links()).toHaveLength(2);
  });

  it("retires an edge when its file leaves the snapshot, and leaves hand-written edges alone", async () => {
    const { g, run } = setup(["a.ts", "b.ts"], { 1: [pr(["a.ts", "b.ts"])] });
    await run([closed(1)]);
    const issueId = g.nodes.find((n) => n.type === "open_issue")!.id;
    g.edges.push({
      id: "hand",
      type: "implements",
      from: issueId,
      to: "file-b.ts",
      revision: 1,
      lifecycle: "active",
      provenance: [],
      derivation: "inferred",
      properties: {},
    });
    g.nodes.find((n) => n.id === "file-b.ts")!.lifecycle = "superseded";
    await run([closed(1)]);
    expect(g.edges.find((e) => e.id === "hand")!.lifecycle).toBe("active");
    expect(
      g
        .links()
        .filter((e) => e.id !== "hand")
        .map((e) => e.to),
    ).toEqual(["file-a.ts"]);
  });

  it("retires edges of an issue that was reopened", async () => {
    const { g, run } = setup(["a.ts"], { 1: [pr(["a.ts"])] });
    await run([closed(1)]);
    await run([closed(1, { state: "open", updated_at: "2026-11-03T00:00:00Z" })]);
    expect(g.links()).toHaveLength(0);
  });

  it("keeps links for unseen issues on a partial list", async () => {
    const { g, run } = setup(["a.ts"], { 1: [pr(["a.ts"])] });
    await run([closed(1)]);
    await run([], { state: "open" });
    expect(g.links()).toHaveLength(1);
  });

  it("keeps existing links when every lookup fails on a cold cache", async () => {
    const { g, run } = setup(["a.ts"], { 1: [pr(["a.ts"])] });
    await run([closed(1)]);
    const before = g.edges.length;
    const failing = await runIssuesSync(
      g.api,
      identity,
      async () => [closed(1)],
      { state: "all" },
      {
        source: async () => {
          throw new Error("no auth");
        },
      },
    );
    expect(failing).toMatchObject({
      linkFailures: 1,
      links: 1,
      linkContributions: 0,
      contributions: 0,
    });
    expect(g.links()).toHaveLength(1);
    expect(g.edges).toHaveLength(before);
  });

  it("survives a failing lookup and can be switched off", async () => {
    const g = fakeGraph(["a.ts"]);
    const result = await runIssuesSync(
      g.api,
      identity,
      async () => [closed(1)],
      { state: "all" },
      {
        source: async () => {
          throw new Error("rate limited");
        },
      },
    );
    expect(result).toMatchObject({ links: 0, linkFailures: 1 });
    const off = setup(["a.ts"], { 1: [pr(["a.ts"])] });
    expect(await off.run([closed(1)], { linkCode: false })).toEqual({
      issues: 1,
      contributions: 2,
    });
    expect(off.calls).toEqual([]);
  });

  it("parses --link-code", () => {
    expect(issuesSyncOptions([]).linkCode).toBe(true);
    expect(issuesSyncOptions(["--link-code", "off"]).linkCode).toBe(false);
    expect(() => issuesSyncOptions(["--link-code", "maybe"])).toThrow(/on\|off/);
  });
});
