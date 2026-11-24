/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture nodes are known to exist. */
/* eslint-disable @typescript-eslint/require-await -- Async mocks implement the API contract. */
import { describe, it, expect, vi } from "vitest";
import type { ContextApi } from "../../packages/code-context/src/api.js";
import {
  issuesNamespace,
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
          (!filters.client_key || n.clientKey === filters.client_key) &&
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
        n.provenance = r.provenance;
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

const hand = (
  g: ReturnType<typeof fakeGraph>,
  id: string,
  title: string,
  extra: Partial<RemoteNode> = {},
): RemoteNode => {
  const n: RemoteNode = {
    id,
    revision: 1,
    lifecycle: "active",
    clientKey: "",
    namespace: "default",
    type: "open_issue",
    title,
    body: "hand-written",
    status: "open",
    properties: {},
    provenance: [],
    derivation: "extracted",
    ...extra,
  };
  g.nodes.push(n);
  return n;
};
const issueUrl = (n: number) => ({
  kind: "url",
  ref: `https://github.com/acme/widgets/issues/${String(n)}`,
});

describe("issues sync adopts hand-written nodes", () => {
  it("revises a node whose title carries the issue number instead of creating one", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 Hand title", {
      provenance: [{ kind: "url", ref: "https://github.com/acme/widgets/pull/9" } as never],
    });
    await run(g, [issue(1, { state: "closed" })]);
    expect(g.nodes.filter((n) => n.type === "open_issue")).toHaveLength(1);
    expect(mine.title).toBe("#1 Issue 1");
    expect(mine.body).toBe("body 1");
    expect(mine.status).toBe("resolved");
    expect(mine.namespace).toBe("default");
    expect(mine.revision).toBe(2);
    // its own evidence is kept and the issue URL is added
    expect(mine.provenance.map((p) => (p as unknown as { ref: string }).ref)).toEqual([
      "https://github.com/acme/widgets/pull/9",
      "https://github.com/acme/widgets/issues/1",
    ]);
    const part = g.edges.filter((e) => e.type === "part_of");
    expect(part.map((e) => [e.from, e.to])).toEqual([["h1", "repo-node"]]);
  });

  it("matches on the issue URL when the title has no number", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "Some note", { provenance: [issueUrl(1) as never] });
    await run(g, [issue(1)]);
    expect(g.nodes.filter((n) => n.type === "open_issue")).toHaveLength(1);
    expect(mine.title).toBe("#1 Issue 1");
  });

  it("updates the adopted node on the next sync, with no duplicate and no new submit when unchanged", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 Hand title");
    await run(g, [issue(1)]);
    const before = g.submits();
    expect((await run(g, [issue(1)])).contributions).toBe(0);
    expect(g.submits()).toBe(before);
    await run(g, [issue(1, { state: "closed", title: "Renamed" })]);
    expect(g.nodes.filter((n) => n.type === "open_issue")).toHaveLength(1);
    expect(mine.status).toBe("resolved");
    expect(mine.title).toBe("#1 Renamed");
    expect(g.edges.filter((e) => e.type === "part_of" && e.lifecycle === "active")).toHaveLength(1);
  });

  it("skips an ambiguous match with a warning and leaves the nodes alone", async () => {
    const g = fakeGraph();
    const a = hand(g, "h1", "#1 One");
    const b = hand(g, "h2", "#1 Two");
    const warn = vi.spyOn(console, "error").mockImplementation(() => undefined);
    await run(g, [issue(1), issue(2)]);
    expect(warn.mock.calls.flat().join("\n")).toMatch(/#1.*(ambiguous|2 )/i);
    warn.mockRestore();
    expect([a.revision, b.revision, a.title, b.title]).toEqual([1, 1, "#1 One", "#1 Two"]);
    expect(
      g.nodes
        .filter((n) => n.type === "open_issue" && n.namespace.startsWith("issues:"))
        .map((n) => n.title),
    ).toEqual(["#2 Issue 2"]);
  });

  it("leaves non-matching hand-written nodes untouched", async () => {
    const g = fakeGraph();
    const other = hand(g, "h1", "#10 Different issue");
    const prefix = hand(g, "h2", "#11 Not #1");
    const wrongType = hand(g, "h3", "#1 A decision", { type: "decision" });
    const wrongRepo = hand(g, "h4", "Elsewhere", {
      provenance: [{ kind: "url", ref: "https://github.com/other/repo/issues/1" } as never],
    });
    const gone = hand(g, "h5", "#1 Gone", { lifecycle: "superseded" });
    await run(g, [issue(1)]);
    for (const n of [other, prefix, wrongType, wrongRepo, gone]) expect(n.revision).toBe(1);
    expect(g.nodes.filter((n) => n.namespace.startsWith("issues:")).map((n) => n.title)).toEqual([
      "#1 Issue 1",
    ]);
  });

  it("prefers the node it already adopted over a later hand-written duplicate", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 One");
    await run(g, [issue(1)]);
    const late = hand(g, "h2", "#1 Late duplicate");
    await run(g, [issue(1, { state: "closed" })]);
    expect(mine.status).toBe("resolved");
    expect(late.revision).toBe(1);
  });

  it("leaves a node another repository's mirror took over", async () => {
    const g = fakeGraph();
    const theirs = hand(g, "h1", "#1 One", {
      properties: { issueMirror: "issues:other:#1" },
    });
    await run(g, [issue(1)]);
    expect(theirs.revision).toBe(1);
    expect(g.nodes.filter((n) => n.namespace.startsWith("issues:"))).toHaveLength(1);
  });

  it("keeps hand-written properties, overwritten only by the mirror's own", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 One", { properties: { owner: "me", url: "old" } });
    await run(g, [issue(1)]);
    expect(mine.properties).toMatchObject({
      owner: "me",
      url: "https://github.com/acme/widgets/issues/1",
      labels: ["bug", "triage"],
    });
    const before = g.submits();
    expect((await run(g, [issue(1)])).contributions).toBe(0);
    expect(g.submits()).toBe(before);
  });

  it("skips adopting an issue whose mirror key has an inactive head, with a warning", async () => {
    const g = fakeGraph();
    const ns = issuesNamespace(REPO);
    const mine = hand(g, "h1", "#1 One");
    hand(g, "old", "#1 Issue 1", {
      namespace: ns,
      clientKey: `${ns}:#1`,
      lifecycle: "superseded",
    });
    const warn = vi.spyOn(console, "error").mockImplementation(() => undefined);
    await run(g, [issue(1)]);
    expect(warn.mock.calls.flat().join("\n")).toMatch(/#1.*inactive/i);
    warn.mockRestore();
    expect(mine.revision).toBe(1);
  });

  it("lets the title prefix win over a foreign issue URL", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 One", {
      provenance: [{ kind: "url", ref: "https://github.com/other/repo/issues/9" } as never],
    });
    await run(g, [issue(1)]);
    expect(mine.revision).toBe(2);
  });

  it("never supersedes an adopted node when its issue is not in a complete list", async () => {
    const g = fakeGraph();
    const mine = hand(g, "h1", "#1 One");
    await run(g, [issue(1)]);
    await run(g, [issue(2)]);
    expect(mine.lifecycle).toBe("active");
  });
});
