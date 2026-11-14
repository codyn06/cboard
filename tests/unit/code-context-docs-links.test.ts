/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture nodes are known to exist. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extractDocs, references, runDocsSync } from "../../packages/code-context/src/docs.js";
import { reconcile, type ContextApi } from "../../packages/code-context/src/api.js";
import { extract } from "../../packages/code-context/src/extract.js";
import type { Contribution } from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

const ORIGIN = "https://github.com/acme/widgets.git";
const git = (root: string, ...args: string[]) =>
  execFileSync("git", ["-c", "user.name=F", "-c", "user.email=f@example.invalid", ...args], {
    cwd: root,
    stdio: "ignore",
  });
const fixture = (files: Record<string, string>) => {
  const root = mkdtempSync(join(tmpdir(), "cboard-docs-links-"));
  git(root, "init");
  git(root, "remote", "add", "origin", ORIGIN);
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  git(root, "add", "-A");
  git(root, "commit", "-m", "fx");
  return root;
};
const linked = {
  "README.md":
    "# Demo\n\nSee [guide](docs/guide.md) and #7.\n\n## Usage\n\nRead [the setup](docs/guide.md#setup), [again](./docs/guide.md#setup), [gone](docs/none.md), `#9`, [site](https://example.com/x.md).\nAlso https://github.com/acme/widgets/issues/8 and https://github.com/other/repo/issues/7.\n",
  "docs/guide.md":
    "# Guide\n\n## Setup\n\nBack to [usage](../README.md#usage) or [top](../README.md).\n\n```\n[x](../README.md) #7\n```\n",
};
const withRepo = async (run: (root: string) => void | Promise<void>, files = linked) => {
  const root = fixture(files);
  try {
    await run(root);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
};

/** In-memory graph with just enough of the server for reconcile. */
function fakeGraph() {
  const nodes: Record<string, unknown>[] = [];
  const edges: Record<string, unknown>[] = [];
  let seq = 0;
  const api = withHeads({
    all: (f: Record<string, string>) => {
      const types = f.types?.split(",");
      return Promise.resolve({
        nodes: nodes.filter(
          (n) =>
            (!f.namespace || n.namespace === f.namespace) &&
            (!f.client_key || n.clientKey === f.client_key) &&
            (!types || types.includes(n.type as string)),
        ),
        edges: [],
        revision: 1,
        truncated: false,
      });
    },
    allEdges: () => Promise.resolve(edges),
    submit: (body: Contribution) => {
      const nodeIds = body.nodes.map((n) => {
        const id = `n${String(++seq)}`;
        nodes.push({ ...n, id, revision: 1, lifecycle: "active" });
        return id;
      });
      for (const e of body.edges)
        edges.push({ ...e, id: `e${String(++seq)}`, revision: 1, lifecycle: "active" });
      for (const r of body.edgeRevisions) {
        const e = edges.find((x) => x.id === r.edgeId)!;
        e.lifecycle = r.lifecycle;
      }
      for (const r of body.revisions)
        Object.assign(
          nodes.find((x) => x.id === r.nodeId)!,
          r,
        );
      return Promise.resolve({
        status: "applied",
        nodeIds,
        edgeIds: [],
        graphRevision: 1,
        conflicts: [],
      });
    },
  }) as unknown as ContextApi;
  return { api, nodes, edges };
}

describe("docs references", () => {
  it("finds relative links and same-repo issue references, skipping code and other repos", () => {
    const found = references(linked["README.md"], { owner: "acme", name: "widgets" });
    expect(found.links).toEqual([
      { path: "docs/guide.md", anchor: "" },
      { path: "docs/guide.md", anchor: "setup" },
      { path: "./docs/guide.md", anchor: "setup" },
      { path: "docs/none.md", anchor: "" },
    ]);
    expect([...found.issues].sort()).toEqual([7, 8]);
    expect(references("see #7", undefined).issues).toEqual([]);
  });

  it("links #N only after start, whitespace, ( or [", () => {
    const github = { owner: "acme", name: "widgets" };
    const issues = (text: string) => references(text, github).issues.sort();
    expect(issues("#1 first\nx (#2) [#3] a #4.")).toEqual([1, 2, 3, 4]);
    expect(issues("a-#5 b:#6 '#7' ##8 v1#9 &#10;")).toEqual([]);
  });
});

describe("docs linking", () => {
  it("links imported files and sections with deduplicated mentions edges", async () => {
    await withRepo((root) => {
      const snap = extractDocs(root);
      const key = (suffix: string) =>
        snap.nodes.find((n) => n.clientKey.endsWith(suffix))!.clientKey;
      const mentions = snap.edges.filter((e) => e.type === "mentions");
      expect(mentions.map((e) => [e.from, e.to]).sort()).toEqual(
        [
          [key("README.md"), key("docs/guide.md")],
          [key("README.md#usage"), key("docs/guide.md#setup")],
          [key("docs/guide.md#setup"), key("README.md#usage")],
          [key("docs/guide.md#setup"), key("README.md")],
        ].sort(),
      );
      expect(snap.issueRefs.map((r) => r.number).sort()).toEqual([7, 8]);
    });
  });
});

describe("docs sync graph links", () => {
  it("needs the code sync's repository node and never creates it", async () => {
    await withRepo(async (root) => {
      const snap = extractDocs(root);
      const code = await extract(root);
      const g = fakeGraph();
      await expect(runDocsSync(g.api, snap)).rejects.toThrow(
        "The repository node is missing from the graph; run `cboard sync` first",
      );
      expect(g.nodes).toHaveLength(0);

      await reconcile(g.api, code, code.namespace);
      await runDocsSync(g.api, snap);
      const repos = g.nodes.filter((n) => n.type === "repository");
      expect(repos).toHaveLength(1);
      expect(repos[0]!.namespace).toBe(snap.codeNamespace);
      expect(
        g.edges.filter((e) => e.type === "derived_from" && e.to === repos[0]!.id),
      ).toHaveLength(snap.summary.files);
    });
  });

  it("does not mutate the snapshot and counts the issue edges it adds", async () => {
    await withRepo(async (root) => {
      const g = fakeGraph();
      const ns = `issues:${createHash("sha256").update(ORIGIN).digest("hex").slice(0, 32)}`;
      g.nodes.push({
        id: "issue-7",
        revision: 1,
        lifecycle: "active",
        clientKey: `${ns}:#7`,
        namespace: ns,
        type: "open_issue",
        title: "#7",
        body: "",
        properties: {},
        provenance: [],
        derivation: "extracted",
      });
      await reconcile(g.api, await extract(root), extractDocs(root).codeNamespace);
      const snap = extractDocs(root);
      const before = snap.edges.length;
      const result = await runDocsSync(g.api, snap);
      expect(snap.edges).toHaveLength(before);
      expect(result.edges).toBe(before + 1);
    });
  });

  it("links mirrored issues, skips unknown ones, and drops edges when links disappear", async () => {
    await withRepo(async (root) => {
      const g = fakeGraph();
      const ns = `issues:${createHash("sha256").update(ORIGIN).digest("hex").slice(0, 32)}`;
      g.nodes.push({
        id: "issue-7",
        revision: 1,
        lifecycle: "active",
        clientKey: `${ns}:#7`,
        namespace: ns,
        type: "open_issue",
        title: "#7",
        body: "",
        properties: {},
        provenance: [],
        derivation: "extracted",
      });
      await reconcile(g.api, await extract(root), extractDocs(root).codeNamespace);
      await runDocsSync(g.api, extractDocs(root));
      const live = () => g.edges.filter((e) => e.type === "mentions" && e.lifecycle === "active");
      const toIssue = () => live().filter((e) => e.to === "issue-7");
      // #7 appears in the README intro; #8 has no mirrored node and is skipped silently.
      expect(toIssue()).toHaveLength(1);
      expect(live()).toHaveLength(5);
      const before = g.edges.length;
      await runDocsSync(g.api, extractDocs(root));
      expect(g.edges).toHaveLength(before);

      writeFileSync(join(root, "README.md"), "# Demo\n\nNothing linked.\n");
      git(root, "add", "-A");
      git(root, "commit", "-m", "unlink");
      await runDocsSync(g.api, extractDocs(root));
      expect(toIssue()).toHaveLength(0);
      expect(live()).toHaveLength(1);
    });
  });
});
