/* eslint-disable @typescript-eslint/no-non-null-assertion, @typescript-eslint/require-await -- Fixture tuples are complete and async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "@cboard/code-context";
import { chunks, reconcile, ContextApi } from "../../packages/code-context/src/api.js";
import type {
  Contribution,
  NodeInput,
  RemoteNode,
  Snapshot,
} from "../../packages/code-context/src/model.js";
const provenance = [
  {
    kind: "repo" as const,
    repo: "fixture",
    commit: "a".repeat(40),
    path: "packages/a.ts",
    startLine: 1,
    endLine: 2,
  },
];
const node = (key: string): NodeInput => ({
  clientKey: key,
  namespace: "fixture",
  type: "symbol",
  title: key,
  body: "",
  properties: {},
  provenance,
  derivation: "extracted",
});
const envelope = (nodes: NodeInput[]): Contribution => ({
  contributionId: "fixture",
  summary: "",
  nodes,
  edges: [],
  revisions: [],
  edgeRevisions: [],
});
describe("code context batching and reconciliation", () => {
  it("extracts committed blobs only and traverses overloaded implementation bodies", async () => {
    const root = mkdtempSync(join(tmpdir(), "cboard-context-fixture-"));
    const git = (args: string[]) => execFileSync("git", args, { cwd: root, stdio: "ignore" });
    try {
      git(["init"]);
      mkdirSync(join(root, "packages"));
      writeFileSync(join(root, ".gitignore"), "packages/secret.ts\npackages/local/\n");
      writeFileSync(
        join(root, "packages/main.ts"),
        'function overloaded(x:string):string; function overloaded(x:string){ return helper(x); } function helper(x:string){return x;} export function caller(){return overloaded("x");}',
      );
      git(["add", "."]);
      git([
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-m",
        "fixture",
      ]);
      writeFileSync(join(root, "packages/secret.ts"), "ignored secret content; invalid syntax {{{");
      mkdirSync(join(root, "packages/local"));
      writeFileSync(join(root, "packages/local/package.json"), '{"secret":"must never upload"}');
      const result = await extract(root, ["packages"]);
      expect(
        result.nodes.some(
          (n) => n.title.includes("secret") || n.title.includes("local/package.json"),
        ),
      ).toBe(false);
      expect(result.nodes.filter((n) => n.type === "symbol")).toHaveLength(3);
      const overloaded = result.nodes.find((n) => n.title.includes("#overloaded"));
      const helper = result.nodes.find((n) => n.title.includes("#helper"));
      expect(overloaded?.body).toContain("helper(x)");
      expect(
        result.edges.some(
          (e) =>
            e.type === "calls" &&
            e.from === overloaded?.clientKey &&
            e.to === helper?.clientKey &&
            e.derivation === "inferred",
        ),
      ).toBe(true);
      expect((await extract(root, ["packages"])).nodes).toEqual(result.nodes);
      writeFileSync(join(root, "packages/main.ts"), "export function replacement(){}");
      git(["add", "."]);
      git([
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-m",
        "replace",
      ]);
      const next = await extract(root, ["packages"]);
      expect(next.commit).not.toBe(result.commit);
      expect(next.nodes.some((n) => n.title.includes("#overloaded"))).toBe(false);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
  it("loads real TS/TSX/JS/JSX WASM grammars and parses declaration/import ASTs", async () => {
    const { parserFor } = await import("../../packages/code-context/src/extract.js");
    const fixtures = [
      [
        ".ts",
        'import { dep } from "./dep"; export interface Shape { size: number }; export class Box implements Shape { size = 1; run() { return dep(); } } function local() {} export const arrow = () => 1; type Alias = Shape;',
      ],
      [".tsx", "export function View() { return <div>Hello</div>; }"],
      [
        ".js",
        'import dep from "./dep.js"; export class Box { run() { return dep(); } } const local = () => 1;',
      ],
      [".jsx", "export const View = () => <div>Hello</div>;"],
    ];
    for (const [extension, source] of fixtures) {
      const parser = await parserFor(extension!);
      const tree = parser.parse(source!);
      try {
        expect(tree).not.toBeNull();
        expect(tree!.rootNode.hasError).toBe(false);
        expect(tree!.rootNode.namedChildren.some((n) => n.type === "export_statement")).toBe(true);
      } finally {
        tree?.delete();
        parser.delete();
      }
    }
  });
  it("bounds item counts and serialized UTF-8 bytes", () => {
    const nodes = Array.from({ length: 430 }, (_, i) => ({
      ...node(String(i)),
      body: "é".repeat(4000),
    }));
    const groups = chunks(nodes, envelope);
    expect(groups.flat()).toEqual(nodes);
    for (const group of groups) {
      expect(group.length).toBeLessThanOrEqual(200);
      expect(Buffer.byteLength(JSON.stringify(envelope(group)))).toBeLessThanOrEqual(200000);
    }
    expect(() => chunks([{ ...node("huge"), body: "x".repeat(200000) }], envelope)).toThrow();
  });
  it("uses authoritative nodes, revises changes, and supersedes missing entities with retained provenance", async () => {
    const existing: RemoteNode[] = ["same", "changed", "removed"].map((key, i) => ({
      ...node(key),
      id: `id${String(i)}`,
      revision: 3,
      lifecycle: "active",
    }));
    const submitted: Contribution[] = [];
    const api = {
      nodeEdges: async () => [],
      allEdges: async () => [],
      all: async (filters: Record<string, string>) => ({
        nodes: filters.namespace ? existing : [],
        edges: [],
        revision: 1,
        truncated: false,
      }),
      submit: async (body: Contribution) => {
        submitted.push(body);
        return {
          status: "applied",
          nodeIds: body.nodes.map((n) => `new-${n.clientKey}`),
          edgeIds: [],
          graphRevision: 2,
          conflicts: [],
        };
      },
    } as unknown as ContextApi;
    const snapshot: Snapshot = {
      nodes: [node("same"), { ...node("changed"), body: "updated" }, node("fresh")],
      edges: [
        {
          type: "contains",
          from: "same",
          to: "fresh",
          properties: {},
          provenance,
          derivation: "extracted",
        },
      ],
    };
    await reconcile(api, snapshot, "fixture");
    expect(submitted.flatMap((c) => c.nodes).map((n) => n.clientKey)).toEqual(["fresh"]);
    const revisions = submitted.flatMap((c) => c.revisions);
    expect(revisions).toHaveLength(2);
    expect(revisions.find((r) => r.nodeId === "id2")).toMatchObject({
      expectedRevision: 3,
      lifecycle: "superseded",
      provenance,
    });
    expect(submitted.flatMap((c) => c.edges)[0]).toMatchObject({ from: "id0", to: "new-fresh" });
  });
  it("submits nothing for an unchanged authoritative snapshot", async () => {
    let calls = 0;
    const n = { ...node("same"), id: "id", revision: 1, lifecycle: "active" };
    const api = {
      nodeEdges: async () => [],
      allEdges: async () => [],
      all: async () => ({ nodes: [n], edges: [], revision: 1, truncated: false }),
      submit: async () => {
        calls++;
      },
    } as unknown as ContextApi;
    expect(
      (await reconcile(api, { nodes: [node("same")], edges: [] }, "fixture")).contributions,
    ).toBe(0);
    expect(calls).toBe(0);
  });
  it("stops on a returned contribution before sending dependent edges", async () => {
    let calls = 0;
    const api = {
      nodeEdges: async () => [],
      allEdges: async () => [],
      all: async () => ({ nodes: [], edges: [], revision: 1, truncated: false }),
      submit: async () => {
        calls++;
        throw new Error("Contribution returned; batch applied nothing: stale revision");
      },
    } as unknown as ContextApi;
    await expect(reconcile(api, { nodes: [node("fresh")], edges: [] }, "fixture")).rejects.toThrow(
      "batch applied nothing",
    );
    expect(calls).toBe(1);
  });
});
