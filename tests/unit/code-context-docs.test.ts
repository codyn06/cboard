/* eslint-disable @typescript-eslint/no-non-null-assertion -- Fixture nodes are known to exist. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { execFileSync } from "node:child_process";
import { extractDocs, adrStatus } from "../../packages/code-context/src/docs.js";
import { reconcile, type ContextApi } from "../../packages/code-context/src/api.js";
import { main } from "../../packages/code-context/src/cboard.js";
import type { Contribution } from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

const commit = (root: string, message: string) => {
  execFileSync("git", ["add", "-A"], { cwd: root, stdio: "ignore" });
  execFileSync(
    "git",
    ["-c", "user.name=F", "-c", "user.email=f@example.invalid", "commit", "-m", message],
    { cwd: root, stdio: "ignore" },
  );
};
const fixture = (files: Record<string, string>) => {
  const root = mkdtempSync(join(tmpdir(), "cboard-docs-fixture-"));
  execFileSync("git", ["init"], { cwd: root, stdio: "ignore" });
  for (const [path, content] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), content);
  }
  commit(root, "fx");
  return root;
};
const files = {
  "README.md":
    "# Demo\n\nIntro text.\n\n## Install\n\nRun it.\n\n### Windows\n\nUse npm.\n\n## Empty\n\n## Usage\n\nCall it.\n",
  "docs/guide.md": "# Guide\n\n## Only\n\nbody\n",
  "docs/adr/0001-pick.md": "# 1. Pick\n\nStatus: Accepted\n\n## Context\n\nWhy.\n",
  "docs/plans/m1.md": "# M1\n\n## Steps\n\nDo it.\n",
  "notes/other.md": "# Other\n\n## A\n\nx\n",
  "docs/big.md": `# Big\n\n## Huge\n\n${"word ".repeat(3000)}\n`,
};
const anchor = (s: { repoKey: string }) => new Map([[s.repoKey, "repo-node"]]);
const withRepo = async (run: (root: string) => void | Promise<void>) => {
  const root = fixture(files);
  try {
    await run(root);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
};

describe("docs extraction", () => {
  it("builds typed nodes, part_of edges, ADR status and merged fragments", async () => {
    await withRepo((root) => {
      const snap = extractDocs(root);
      const by = (suffix: string) => snap.nodes.find((n) => n.clientKey.endsWith(suffix))!;
      expect(by("README.md").type).toBe("source");
      expect(by("docs/adr/0001-pick.md")).toMatchObject({ type: "decision", status: "accepted" });
      expect(by("docs/plans/m1.md").type).toBe("plan");
      expect(snap.nodes.some((n) => n.clientKey.includes("notes/other"))).toBe(false);
      // H3 folded into H2; heading-only "Empty" merged into "Install".
      const install = by("README.md#install");
      expect(install.type).toBe("excerpt");
      expect(install.body).toContain("### Windows");
      expect(install.body).toContain("## Empty");
      expect(snap.nodes.some((n) => n.clientKey.endsWith("#empty"))).toBe(false);
      expect(snap.nodes.some((n) => n.clientKey.endsWith("#windows"))).toBe(false);
      expect(snap.edges.filter((e) => e.type === "part_of")).toContainEqual(
        expect.objectContaining({ from: install.clientKey, to: by("README.md").clientKey }),
      );
      expect(snap.edges.filter((e) => e.type === "derived_from")).toHaveLength(snap.summary.files);
    });
  });
  it("caps bodies at 8 KB and flags bodyTruncated", async () => {
    await withRepo((root) => {
      const huge = extractDocs(root).nodes.find((n) => n.clientKey.endsWith("big.md#huge"))!;
      expect(Buffer.byteLength(huge.body)).toBeLessThanOrEqual(8192);
      expect(huge.properties.bodyTruncated).toBe(true);
    });
  });
  it("honours docs include/exclude globs", async () => {
    await withRepo((root) => {
      const paths = (c: { include?: string[]; exclude?: string[] }) =>
        extractDocs(root, c)
          .nodes.filter((n) => ["source", "decision", "plan"].includes(n.type))
          .map((n) => n.properties.path);
      expect(paths({ include: ["notes/**"] })).toEqual(["notes/other.md"]);
      expect(paths({ exclude: ["docs/big.md", "docs/plans/**", "docs/adr/**"] }).sort()).toEqual([
        "README.md",
        "docs/guide.md",
      ]);
    });
  });
  it("reads ADR status from a Status heading", () => {
    expect(adrStatus("# T\n\n## Status\n\nProposed\n")).toBe("proposed");
    expect(adrStatus("# T\n")).toBeUndefined();
  });
});

describe("docs reconcile", () => {
  it("submits nothing on an unchanged re-run and supersedes a removed section", async () => {
    await withRepo(async (root) => {
      const stored = new Map<string, Record<string, unknown>>();
      const submitted: Contribution[] = [];
      const edges: Record<string, unknown>[] = [];
      let n = 0;
      const api = withHeads({
        nodeEdges: () => Promise.resolve([]),
        allEdges: () => Promise.resolve(edges),
        all: (filters: Record<string, string>) =>
          Promise.resolve({
            nodes: filters.namespace ? [...stored.values()] : [],
            edges: [],
            revision: 1,
            truncated: false,
          }),
        submit: (body: Contribution) => {
          submitted.push(body);
          const ids = body.nodes.map((node) => {
            const id = `id${String(n++)}`;
            stored.set(node.clientKey, { ...node, id, revision: 1, lifecycle: "active" });
            return id;
          });
          for (const e of body.edges)
            edges.push({ ...e, id: `e${String(n++)}`, revision: 1, lifecycle: "active" });
          for (const r of body.revisions) {
            const key = [...stored.keys()].find((k) => stored.get(k)!.id === r.nodeId)!;
            stored.set(key, { ...stored.get(key)!, ...r });
          }
          return Promise.resolve({
            status: "applied",
            nodeIds: ids,
            edgeIds: [],
            graphRevision: 1,
            conflicts: [],
          });
        },
      }) as unknown as ContextApi;
      const first = extractDocs(root);
      await reconcile(api, first, first.namespace, true, anchor(first));
      const count = submitted.length;
      expect(count).toBeGreaterThan(0);
      const again = await reconcile(api, extractDocs(root), first.namespace, true, anchor(first));
      expect(again.contributions).toBe(0);
      expect(submitted).toHaveLength(count);

      writeFileSync(join(root, "docs/guide.md"), "# Guide\n\nNo sections now.\n");
      commit(root, "rm");
      const next = extractDocs(root);
      await reconcile(api, next, next.namespace, true, anchor(next));
      const superseded = submitted
        .flatMap((c) => c.revisions)
        .filter((r) => r.lifecycle === "superseded");
      expect(superseded).toHaveLength(1);
    });
  });
});

describe("cboard docs command", () => {
  it("lists docs sync in --help", async () => {
    const lines: string[] = [];
    const log = console.log;
    console.log = (m: string) => lines.push(m);
    try {
      await main(["--help"]);
    } finally {
      console.log = log;
    }
    expect(lines.join("\n")).toContain("docs sync");
  });
});
