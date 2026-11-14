/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture nodes are known to exist. */
/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import type { ContextApi } from "../../packages/code-context/src/api.js";
import {
  issuesSyncOptions,
  parseGithubRemote,
  runIssuesSync,
  type GithubIssue,
} from "../../packages/code-context/src/issues.js";
import type {
  Contribution,
  RemoteEdge,
  RemoteNode,
} from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

const REPO = "https://github.com/acme/widgets.git";
const CODE_NS = "code:abc";
const REPO_KEY = `${CODE_NS}:.`;
const identity = { repo: REPO, namespace: CODE_NS };

/** In-memory graph that applies contributions the way the server does (enough for reconcile). */
function fakeGraph() {
  const nodes: RemoteNode[] = [
    {
      id: "repo-node",
      revision: 1,
      lifecycle: "active",
      clientKey: REPO_KEY,
      namespace: CODE_NS,
      type: "repository",
      title: "Repository",
      body: "",
      properties: {},
      provenance: [],
      derivation: "extracted",
    },
  ];
  const edges: RemoteEdge[] = [];
  let submits = 0;
  let seq = 0;
  const api = withHeads({
    all: async (filters: Record<string, string>) => {
      const types = filters.types?.split(",");
      const list = nodes.filter(
        (n) =>
          (!filters.namespace || n.namespace === filters.namespace) &&
          (!types || types.includes(n.type)),
      );
      return { nodes: list, edges: [], revision: 1, truncated: false };
    },
    allEdges: async () => edges,
    submit: async (body: Contribution) => {
      submits++;
      const nodeIds = body.nodes.map((n) => {
        const id = `n${String(++seq)}`;
        nodes.push({ ...n, id, revision: 1, lifecycle: "active" });
        return id;
      });
      for (const r of body.revisions) {
        const n = nodes.find((x) => x.id === r.nodeId);
        if (!n) throw new Error("unknown node");
        if (r.title !== undefined) n.title = r.title;
        if (r.body !== undefined) n.body = r.body;
        if (r.status !== undefined) n.status = r.status;
        if (r.properties) n.properties = r.properties;
        if (r.lifecycle) n.lifecycle = r.lifecycle;
        n.revision++;
      }
      for (const e of body.edges)
        edges.push({ ...e, id: `e${String(++seq)}`, revision: 1, lifecycle: "active" });
      return { status: "applied", nodeIds, edgeIds: [], graphRevision: 2, conflicts: [] };
    },
  }) as unknown as ContextApi;
  return { api, nodes, edges, submits: () => submits };
}

const issue = (n: number, extra: Partial<GithubIssue> = {}): GithubIssue => ({
  number: n,
  title: `Issue ${String(n)}`,
  body: `  body ${String(n)}  \n`,
  state: "open",
  html_url: `https://github.com/acme/widgets/issues/${String(n)}`,
  labels: [{ name: "bug" }, "triage"],
  ...extra,
});
const run = (
  g: ReturnType<typeof fakeGraph>,
  issues: GithubIssue[],
  opts: { state?: "all" | "open"; limit?: number } = {},
) => runIssuesSync(g.api, identity, async () => issues, { state: opts.state ?? "all", ...opts });

describe("issues sync", () => {
  it("creates open_issue nodes linked to the repository node, excluding PRs", async () => {
    const g = fakeGraph();
    await run(g, [issue(1), issue(2, { pull_request: {} }), issue(3, { state: "closed" })]);
    const issues = g.nodes.filter((n) => n.type === "open_issue");
    expect(issues.map((n) => [n.title, n.status])).toEqual([
      ["#1 Issue 1", "open"],
      ["#3 Issue 3", "resolved"],
    ]);
    expect(issues[0]?.body).toBe("body 1");
    expect(issues[0]?.properties).toEqual({
      url: "https://github.com/acme/widgets/issues/1",
      labels: ["bug", "triage"],
    });
    expect(issues[0]?.namespace).toMatch(/^issues:/);
    expect(g.edges).toHaveLength(2);
    expect(g.edges.every((e) => e.type === "part_of" && e.to === "repo-node")).toBe(true);
  });

  it("submits nothing when re-run unchanged", async () => {
    const g = fakeGraph();
    await run(g, [issue(1), issue(2)]);
    const before = g.submits();
    const result = await run(g, [issue(1), issue(2)]);
    expect(result.contributions).toBe(0);
    expect(g.submits()).toBe(before);
  });

  it("revises status when an issue closes", async () => {
    const g = fakeGraph();
    await run(g, [issue(1)]);
    await run(g, [issue(1, { state: "closed" })]);
    const n = g.nodes.find((x) => x.type === "open_issue");
    expect(n?.status).toBe("resolved");
    expect(n?.lifecycle).toBe("active");
  });

  it("maps closed issues from labels and state_reason, and flags truncated bodies", async () => {
    const g = fakeGraph();
    const closed = (n: number, extra: Partial<GithubIssue>) =>
      issue(n, { state: "closed", labels: [], ...extra });
    await run(g, [
      closed(1, { state_reason: "completed" }),
      closed(2, { state_reason: "not_planned" }),
      closed(3, { labels: ["wontfix"], state_reason: "completed" }),
      closed(4, { labels: [{ name: "Duplicate" }] }),
      closed(5, { labels: ["invalid"], state_reason: "not_planned" }),
      closed(6, {}),
      issue(7, { body: "x".repeat(4001) }),
      issue(8),
    ]);
    const by = (n: number) => g.nodes.find((x) => x.title.startsWith(`#${String(n)} `))!;
    expect([1, 2, 3, 4, 5, 6].map((n) => by(n).status)).toEqual([
      "resolved",
      "wontfix",
      "wontfix",
      "moot",
      "moot",
      "resolved",
    ]);
    expect(by(7).body).toHaveLength(4000);
    expect(by(7).properties.bodyTruncated).toBe(true);
    expect(by(8).properties.bodyTruncated).toBeUndefined();
  });

  it("does not supersede unseen issues for --state open or --limit", async () => {
    const g = fakeGraph();
    await run(g, [issue(1), issue(2)]);
    await run(g, [issue(1)], { state: "open" });
    await run(g, [issue(1)], { limit: 1 });
    expect(g.nodes.filter((n) => n.type === "open_issue" && n.lifecycle === "active")).toHaveLength(
      2,
    );
  });

  it("fails clearly when the repository node is missing", async () => {
    const g = fakeGraph();
    g.nodes.length = 0;
    await expect(run(g, [issue(1)])).rejects.toThrow(/cboard sync/);
  });

  it("applies --limit", async () => {
    const g = fakeGraph();
    await run(g, [issue(1), issue(2), issue(3)], { limit: 2 });
    expect(g.nodes.filter((n) => n.type === "open_issue")).toHaveLength(2);
  });
});

describe("issues helpers", () => {
  it("parses owner/repo from https and ssh remotes", () => {
    expect(parseGithubRemote("https://github.com/acme/widgets.git")).toEqual({
      owner: "acme",
      name: "widgets",
    });
    expect(parseGithubRemote("git@github.com:acme/widgets")).toEqual({
      owner: "acme",
      name: "widgets",
    });
    expect(() => parseGithubRemote("local:/x/.git")).toThrow(/GitHub/);
  });
  it("parses options", () => {
    expect(issuesSyncOptions(["--state", "open", "--limit", "5"])).toMatchObject({
      state: "open",
      limit: 5,
    });
    expect(issuesSyncOptions([])).toMatchObject({ state: "all" });
    expect(() => issuesSyncOptions(["--state", "closed"])).toThrow(/all\|open/);
    expect(() => issuesSyncOptions(["--limit", "0"])).toThrow(/limit/);
  });
});
