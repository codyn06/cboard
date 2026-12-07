/* eslint-disable @typescript-eslint/no-non-null-assertion, @typescript-eslint/require-await -- Fixture tuples are complete and async mocks implement the API contract. */
import { describe, it, expect } from "vitest";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { extract } from "@codyn06/cboard";
import {
  BATCH_ITEMS,
  chunks,
  reconcile,
  ContextApi,
  GraphHttpError,
  GraphToolError,
} from "../../packages/code-context/src/api.js";
import type {
  Contribution,
  NodeInput,
  RemoteNode,
  Snapshot,
} from "../../packages/code-context/src/model.js";
import { withHeads } from "./heads-mock.js";

function withServerDefaults(c: Contribution) {
  return {
    ...c,
    nodes: c.nodes.map((n) => ({
      ...n,
      aliases: [] as string[],
    })),
  };
}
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
      expect(group.length).toBeLessThanOrEqual(BATCH_ITEMS);
      expect(Buffer.byteLength(JSON.stringify(envelope(group)))).toBeLessThanOrEqual(200000);
    }
    expect(() => chunks([{ ...node("huge"), body: "x".repeat(200000) }], envelope)).toThrow();
  });
  // The server measures the contribution after the MCP tool schema fills defaults (aliases,
  // edges, revisions…), so a batch must also fit the budget in its parsed form.
  it("keeps batches within the server byte budget after schema defaults are applied", () => {
    const nodes = Array.from({ length: 600 }, (_, i) => ({
      ...node(String(i)),
      body: "x".repeat(900),
    }));
    for (const group of chunks(nodes, envelope)) {
      const parsed = withServerDefaults(envelope(group));
      expect(Buffer.byteLength(JSON.stringify(parsed))).toBeLessThanOrEqual(200000);
    }
  });
  describe("retry on a failed batch", () => {
    const fresh = (n: number): Snapshot => ({
      nodes: Array.from({ length: n }, (_, i) => node(`k${String(i)}`)),
      edges: [],
    });
    const fakeApi = (
      submit: (body: Contribution) => Promise<unknown>,
      recorded = false,
    ): { api: ContextApi; sizes: number[] } => {
      const sizes: number[] = [];
      const api = withHeads({
        nodeEdges: async () => [],
        allEdges: async () => [],
        all: async () => ({ nodes: [], edges: [], revision: 1, truncated: false }),
        contributionRecorded: async () => recorded,
        submit: async (body: Contribution) => {
          sizes.push(body.nodes.length);
          return submit(body);
        },
      }) as unknown as ContextApi;
      return { api, sizes };
    };
    const ok = (body: Contribution) => ({
      status: "applied",
      nodeIds: body.nodes.map((n) => `id-${n.clientKey}`),
      edgeIds: [],
      graphRevision: 2,
      conflicts: [],
    });
    it("retries a 500 batch once as two halves and applies both", async () => {
      let first = true;
      const { api, sizes } = fakeApi(async (body) => {
        if (first) {
          first = false;
          throw new GraphHttpError(500);
        }
        return ok(body);
      });
      await reconcile(api, fresh(10), "ns");
      expect(sizes).toEqual([10, 5, 5]);
    });
    it("retries an INTERNAL tool error (statement timeout) as two halves", async () => {
      let first = true;
      const { api, sizes } = fakeApi(async (body) => {
        if (first) {
          first = false;
          throw new GraphToolError("submit_contribution", "INTERNAL");
        }
        return ok(body);
      });
      await reconcile(api, fresh(10), "ns");
      expect(sizes).toEqual([10, 5, 5]);
    });
    it("rethrows an INTERNAL failure of a one-item batch without retry", async () => {
      const { api, sizes } = fakeApi(async () => {
        throw new GraphToolError("submit_contribution", "INTERNAL");
      });
      await expect(reconcile(api, fresh(1), "ns")).rejects.toThrow("INTERNAL");
      expect(sizes).toEqual([1]);
    });
    it("stops when a half fails again", async () => {
      let calls = 0;
      const { api, sizes } = fakeApi(async (body) => {
        if (++calls <= 2) throw new GraphHttpError(500);
        return ok(body);
      });
      await expect(reconcile(api, fresh(10), "ns")).rejects.toThrow("Graph HTTP 500");
      expect(sizes).toEqual([10, 5]);
    });
    it("does not retry a 4xx or a batch the server already recorded", async () => {
      const a = fakeApi(async () => {
        throw new GraphHttpError(403);
      });
      await expect(reconcile(a.api, fresh(10), "ns")).rejects.toThrow("Graph HTTP 403");
      expect(a.sizes).toEqual([10]);
      const b = fakeApi(async () => {
        throw new GraphHttpError(502);
      }, true);
      await expect(reconcile(b.api, fresh(10), "ns")).rejects.toThrow("Graph HTTP 502");
      expect(b.sizes).toEqual([10]);
    });
  });
  it("uses authoritative nodes, revises changes, and supersedes missing entities with retained provenance", async () => {
    const existing: RemoteNode[] = ["same", "changed", "removed"].map((key, i) => ({
      ...node(key),
      id: `id${String(i)}`,
      revision: 3,
      lifecycle: "active",
    }));
    const submitted: Contribution[] = [];
    const api = withHeads({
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
    }) as unknown as ContextApi;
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
    const api = withHeads({
      nodeEdges: async () => [],
      allEdges: async () => [],
      all: async () => ({ nodes: [n], edges: [], revision: 1, truncated: false }),
      submit: async () => {
        calls++;
      },
    }) as unknown as ContextApi;
    expect(
      (await reconcile(api, { nodes: [node("same")], edges: [] }, "fixture")).contributions,
    ).toBe(0);
    expect(calls).toBe(0);
  });
  it("stops on a returned contribution before sending dependent edges", async () => {
    let calls = 0;
    const api = withHeads({
      nodeEdges: async () => [],
      allEdges: async () => [],
      all: async () => ({ nodes: [], edges: [], revision: 1, truncated: false }),
      submit: async () => {
        calls++;
        throw new Error("Contribution returned; batch applied nothing: stale revision");
      },
    }) as unknown as ContextApi;
    await expect(reconcile(api, { nodes: [node("fresh")], edges: [] }, "fixture")).rejects.toThrow(
      "batch applied nothing",
    );
    expect(calls).toBe(1);
  });
});

describe("ContextApi.submit", () => {
  const project = "019a4000-0000-7000-8000-000000000011";
  const body: Contribution = {
    contributionId: "c1",
    summary: "s",
    nodes: [],
    edges: [],
    revisions: [],
    edgeRevisions: [],
  };
  const receipt = { contributionId: "c1", status: "applied", conflicts: [], nodeIds: ["n1"] };
  const mcpReply = (result: unknown) =>
    new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  const toolText = (payload: unknown) => ({
    content: [{ type: "text", text: JSON.stringify(payload) }],
  });
  async function withFetch(reply: Response, run: (api: ContextApi) => Promise<void>) {
    const original = globalThis.fetch;
    const calls: { url: string; init: RequestInit }[] = [];
    globalThis.fetch = (async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return reply;
    }) as typeof fetch;
    try {
      await run(new ContextApi("https://graph.example/", project, "secret"));
    } finally {
      globalThis.fetch = original;
    }
    return calls;
  }

  // A CDN web application firewall in front of the hosted service blocks the REST contribution
  // route for code-sync payloads; the MCP tool accepts the same contribution.
  it("submits through the MCP submit_contribution tool and unwraps the receipt", async () => {
    let result: unknown;
    const calls = await withFetch(
      mcpReply(toolText({ untrusted: true, notice: "n", data: receipt })),
      async (api) => {
        result = await api.submit(body);
      },
    );
    expect(result).toEqual(receipt);
    expect(calls).toHaveLength(1);
    expect(calls[0]!.url).toBe("https://graph.example/mcp");
    const headers = calls[0]!.init.headers as Record<string, string>;
    expect(headers.authorization).toBe("Bearer secret");
    expect(headers.accept).toContain("application/json");
    const sent = JSON.parse(calls[0]!.init.body as string) as {
      params: { name: string; arguments: Record<string, unknown> };
    };
    expect(sent).toMatchObject({ jsonrpc: "2.0", method: "tools/call" });
    expect(sent.params.name).toBe("submit_contribution");
    // #65: the contribution travels base64-encoded so the CDN firewall cannot pattern-match it.
    expect(Object.keys(sent.params.arguments).sort()).toEqual(["contribution_b64", "project_id"]);
    expect(sent.params.arguments.project_id).toBe(project);
    expect(
      JSON.parse(
        Buffer.from(sent.params.arguments.contribution_b64 as string, "base64").toString(),
      ),
    ).toEqual(body);
  });
  it("throws the tool error code when the MCP tool fails", async () => {
    await withFetch(
      mcpReply({ isError: true, ...toolText({ code: "FORBIDDEN", message: "no" }) }),
      async (api) => {
        await expect(api.submit(body)).rejects.toThrow("Graph MCP submit_contribution: FORBIDDEN");
      },
    );
  });
  it("still refuses a returned contribution", async () => {
    await withFetch(
      mcpReply(toolText({ data: { ...receipt, status: "returned", conflicts: [{ code: "X" }] } })),
      async (api) => {
        await expect(api.submit(body)).rejects.toThrow("batch applied nothing");
      },
    );
  });
  it("contributionRecorded maps NOT_FOUND to false, success to true, other errors rethrown", async () => {
    const reply = (code?: string) =>
      code
        ? mcpReply({ isError: true, ...toolText({ code }) })
        : mcpReply(toolText({ data: receipt }));
    for (const [code, expected] of [
      ["NOT_FOUND", false],
      [undefined, true],
    ] as const)
      await withFetch(reply(code), async (api) => {
        expect(await api.contributionRecorded("c1")).toBe(expected);
      });
    await withFetch(reply("FORBIDDEN"), async (api) => {
      await expect(api.contributionRecorded("c1")).rejects.toThrow("FORBIDDEN");
    });
  });
  it("reports a non-OK HTTP status", async () => {
    await withFetch(new Response("<html>Blocked</html>", { status: 403 }), async (api) => {
      await expect(api.submit(body)).rejects.toThrow("Graph HTTP 403");
    });
  });
});
