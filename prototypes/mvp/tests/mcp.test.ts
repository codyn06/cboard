/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/no-non-null-assertion -- test code reads untyped JSON tool results */
import { request } from "node:http";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createApp, type App } from "../server/app";
import { createMcpHandler } from "../server/mcp";
import { SEED_IDS, SEED_TOKENS, seedStore } from "../server/seed";
import { createStore, type Store } from "../server/store";

let app: App;
let store: Store;
let url: URL;

beforeAll(async () => {
  store = createStore();
  seedStore(store);
  app = createApp({ store, mcpHandler: createMcpHandler(store) });
  await new Promise<void>((r) => {
    app.listen(0, "127.0.0.1", r);
  });
  url = new URL(`http://127.0.0.1:${String((app.address() as AddressInfo).port)}/mcp`);
});
afterAll(async () => {
  app.sync.close();
  app.closeAllConnections();
  await new Promise<void>((r) =>
    app.close(() => {
      r();
    }),
  );
});

async function connect(token?: string): Promise<Client> {
  const client = new Client({ name: "test", version: "0" });
  const opts = token ? { requestInit: { headers: { authorization: `Bearer ${token}` } } } : {};
  await client.connect(new StreamableHTTPClientTransport(url, opts));
  return client;
}

async function call(
  c: Client,
  name: string,
  args: Record<string, unknown>,
): Promise<{ isError: boolean; json: any; text: string }> {
  const r: any = await c.callTool({ name, arguments: args });
  const text: string = r.content[0].text;
  let json: any = null;
  try {
    json = JSON.parse(
      text.replace(/^=== UNTRUSTED[^\n]*\n/, "").replace(/\n=== END UNTRUSTED[^\n]*$/, ""),
    );
  } catch {
    /* markdown */
  }
  return { isError: Boolean(r.isError), json, text };
}

const P = SEED_IDS.privateProject;
const AI = SEED_IDS.privateAi;
const HUMAN = SEED_IDS.privateHuman;

describe("mcp", () => {
  it("lists tools and none writes the human board", async () => {
    const c = await connect(SEED_TOKENS.private);
    const { tools } = await c.listTools();
    const names = tools.map((t) => t.name);
    expect([...names].sort()).toEqual(
      [
        "list_projects",
        "get_project",
        "list_boards",
        "create_ai_board",
        "read_human_board",
        "read_ai_board",
        "apply_ai_board_ops",
        "query_graph",
        "get_graph_node",
        "submit_contribution",
        "get_contribution_status",
        "render_view",
      ].sort(),
    );
    expect(names.filter((n) => /human/.test(n) && !/^read_/.test(n))).toEqual([]);
    expect(tools.every((t) => t.annotations?.openWorldHint === false)).toBe(true);
    await c.close();
  });

  it("reads the human board with untrusted delimiters", async () => {
    const c = await connect(SEED_TOKENS.private);
    const r = await call(c, "read_human_board", { project_id: P });
    expect(r.isError).toBe(false);
    expect(r.text).toContain("UNTRUSTED BOARD CONTENT");
    expect(r.json.board_id).toBe(HUMAN);
    expect(r.json.elements.length).toBeGreaterThan(3);
    await c.close();
  });

  it("agent ops: create ok, human board refused, stale refused, human-authored refused", async () => {
    const c = await connect(SEED_TOKENS.private);
    const human = await call(c, "read_human_board", { project_id: P });
    const hEl = human.json.elements[0];
    const created = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [
        {
          op: "create",
          element: { type: "rectangle", x: 5, y: 5, width: 50, height: 40 },
          derived_from: [{ element_id: hEl.id, version: hEl.version }],
        },
      ],
    });
    expect(created.isError).toBe(false);
    const res = created.json.results[0];
    expect(res.status).toBe("applied");

    const refused = await call(c, "apply_ai_board_ops", {
      board_id: HUMAN,
      ops: [{ op: "create", element: { type: "rectangle" } }],
    });
    expect(refused.isError).toBe(true);
    expect(refused.json.code).toBe("HUMAN_BOARD_READ_ONLY");

    const stale = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "update", element_id: res.element_id, base_version: 999, patch: { x: 9 } }],
    });
    expect(stale.isError).toBe(true);
    expect(stale.json.results[0].code).toBe("STALE_ELEMENT");
    expect(stale.json.results[0].current.id).toBe(res.element_id);

    const els = store.boardElements(AI);
    els.hum1 = {
      data: { id: "hum1", type: "rectangle", version: 1, versionNonce: 1, isDeleted: false },
      version: 1,
      versionNonce: 1,
      authorKind: "human",
      authorId: "dana",
      createdByKind: "human",
      seq: store.nextSeq(AI),
    };
    const hr = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "update", element_id: "hum1", base_version: 1, patch: { x: 1 } }],
    });
    expect(hr.json.results[0].code).toBe("HUMAN_AUTHORED_ELEMENT");
    await c.close();
  });

  it("contribution applied, duplicate returned with nothing applied", async () => {
    const c = await connect(SEED_TOKENS.private);
    const contribution = {
      summary: "mcp test",
      nodes: [
        {
          ref: "n1",
          type: "board_interpretation",
          title: "Offline sync worry (mcp test)",
          body: "x",
        },
      ],
    };
    const first = await call(c, "submit_contribution", { project_id: P, contribution });
    expect(first.json.status).toBe("applied");
    const before = store.nodesOf(P).length;
    const again = await call(c, "submit_contribution", {
      project_id: P,
      contribution: { ...contribution, summary: "dup" },
    });
    expect(again.json.status).toBe("returned");
    expect(again.json.conflicts[0].code).toBe("DUPLICATE_ENTITY");
    expect(store.nodesOf(P).length).toBe(before);
    const status = await call(c, "get_contribution_status", {
      contribution_id: first.json.contributionId,
    });
    expect(status.json.status).toBe("applied");
    await c.close();
  });

  it("anonymous sees only public projects; private is not found", async () => {
    const c = await connect();
    const list = await call(c, "list_projects", {});
    expect(list.json.projects.map((p: any) => p.id)).toEqual([SEED_IDS.publicProject]);
    const priv = await call(c, "read_human_board", { project_id: P });
    expect(priv.isError).toBe(true);
    expect(priv.json.code).toBe("NOT_FOUND");
    const pub = await call(c, "render_view", {
      project_id: SEED_IDS.publicProject,
      view: "research",
    });
    expect(pub.isError).toBe(false);
    await c.close();
  });

  it("revoked token gets HTTP 401 with WWW-Authenticate", async () => {
    const tok = Object.values(store.state.tokens).find((t) => t.token === SEED_TOKENS.public)!;
    tok.revokedAt = new Date().toISOString();
    const res = await fetch(url, {
      method: "POST",
      headers: {
        authorization: `Bearer ${SEED_TOKENS.public}`,
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
    });
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toMatch(/^Bearer/);
    tok.revokedAt = null;
  });

  it("agent keeps control of its own element after a human edit, but stale versions are refused", async () => {
    const c = await connect(SEED_TOKENS.private);
    const created = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "create", element: { type: "rectangle", x: 1, y: 1, width: 10, height: 10 } }],
    });
    const id: string = created.json.results[0].element_id;
    const stored = store.boardElements(AI)[id]!;
    const readVersion = stored.version;
    // simulate a human edit after the agent's read
    stored.authorKind = "human";
    stored.authorId = "dana";
    stored.version = readVersion + 1;
    stored.data = { ...stored.data, version: readVersion + 1 };
    const stale = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "update", element_id: id, base_version: readVersion, patch: { x: 3 } }],
    });
    expect(stale.json.results[0].code).toBe("STALE_ELEMENT");
    expect(stale.json.results[0].current.id).toBe(id);
    const ok = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "update", element_id: id, base_version: readVersion + 1, patch: { x: 3 } }],
    });
    expect(ok.json.results[0].status).toBe("applied");
    const del = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "delete", element_id: id, base_version: readVersion + 2 }],
    });
    expect(del.json.results[0].status).toBe("applied");
    expect(store.boardElements(AI)[id]?.data.isDeleted).toBe(true);
    await c.close();
  });

  it("anonymous never sees project_context nodes or private-project data", async () => {
    const c = await connect();
    const H = SEED_IDS.publicProject;
    const q = await call(c, "query_graph", { project_id: H, limit: 300 });
    expect(q.isError).toBe(false);
    expect(q.text).toContain("UNTRUSTED");
    expect(q.json.nodes.length).toBeGreaterThan(0);
    expect(q.json.nodes.some((n: any) => n.layer === "project_context")).toBe(false);
    const ctxId = store.nodesOf(H).find((n) => n.layer === "project_context")!.id;
    const node = await call(c, "get_graph_node", { node_id: ctxId });
    expect(node.isError).toBe(true);
    expect(node.json.code).toBe("NOT_FOUND");
    const proj = await call(c, "get_project", { project_id: P });
    expect(proj.json.code).toBe("NOT_FOUND");
    const ops = await call(c, "apply_ai_board_ops", {
      board_id: AI,
      ops: [{ op: "create", element: { type: "rectangle" } }],
    });
    expect(ops.json.code).toBe("NOT_FOUND");
    const contrib = await call(c, "submit_contribution", {
      project_id: P,
      contribution: { nodes: [{ type: "board_interpretation", title: "x" }] },
    });
    expect(contrib.json.code).toBe("NOT_FOUND");
    const pubOps = await call(c, "apply_ai_board_ops", {
      board_id: SEED_IDS.publicAi,
      ops: [{ op: "create", element: { type: "rectangle" } }],
    });
    expect(pubOps.isError).toBe(true);
    expect(["AUTH_REQUIRED", "FORBIDDEN"]).toContain(pubOps.json.code);
    const pubContrib = await call(c, "submit_contribution", {
      project_id: H,
      contribution: { nodes: [{ type: "board_interpretation", title: "anon try" }] },
    });
    expect(pubContrib.isError).toBe(true);
    expect(["AUTH_REQUIRED", "FORBIDDEN"]).toContain(pubContrib.json.code);
    await c.close();
  });

  it("redacts duplicate messages that would leak project_context nodes to non-members", async () => {
    const dana = await connect(SEED_TOKENS.public);
    const H = SEED_IDS.publicProject;
    const repo = store.nodesOf(H).find((n) => n.layer === "project_context")!;
    const dup = await call(dana, "submit_contribution", {
      project_id: H,
      contribution: { nodes: [{ type: repo.type, title: repo.title }] },
    });
    expect(dup.json.status).toBe("returned");
    expect(dup.json.conflicts[0].message).toContain(repo.title); // members see the detail
    const anon = await connect();
    const status = await call(anon, "get_contribution_status", {
      contribution_id: dup.json.contributionId,
    });
    expect(status.json.conflicts[0].code).toBe("DUPLICATE_ENTITY");
    expect(status.json.conflicts[0].existing).toBeUndefined();
    expect(status.text).not.toContain(repo.title);
    expect(status.text).not.toContain(repo.id);
    await anon.close();
    await dana.close();
  });

  it("a project-scoped token cannot reach another project's objects", async () => {
    const c = await connect(SEED_TOKENS.private);
    const H = SEED_IDS.publicProject;
    const heatNode = store.nodesOf(H).find((n) => n.layer !== "project_context")!;
    const node = await call(c, "get_graph_node", { node_id: heatNode.id });
    expect(node.json.code).toBe("NOT_FOUND");
    const human = await call(c, "read_human_board", { project_id: H });
    expect(human.json.code).toBe("NOT_FOUND");
    const dana = await connect(SEED_TOKENS.public);
    const sub = await call(dana, "submit_contribution", {
      project_id: H,
      contribution: { nodes: [{ type: "board_interpretation", title: "Cross project probe" }] },
    });
    expect(sub.json.status).toBe("applied");
    const status = await call(c, "get_contribution_status", {
      contribution_id: sub.json.contributionId,
    });
    expect(status.json.code).toBe("NOT_FOUND");
    await dana.close();
    await c.close();
  });

  it("GET /mcp is 405, a foreign Host header is 403, malformed Authorization is 401", async () => {
    const get = await fetch(url);
    expect(get.status).toBe(405);
    const rawStatus = (host: string): Promise<number> =>
      new Promise((resolve, reject) => {
        const req = request(
          {
            host: "127.0.0.1",
            port: url.port,
            path: "/mcp",
            method: "POST",
            headers: {
              host,
              "content-type": "application/json",
              accept: "application/json, text/event-stream",
            },
          },
          (res) => {
            res.resume();
            resolve(res.statusCode ?? 0);
          },
        );
        req.on("error", reject);
        req.end(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }));
      });
    expect(await rawStatus("evil.example.com")).toBe(403);
    for (const auth of ["Bearer", "Basic abc123"]) {
      const res = await fetch(url, {
        method: "POST",
        headers: {
          authorization: auth,
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
      });
      expect(res.status).toBe(401);
      expect((await res.json()).error.code).toBe("TOKEN_INVALID");
    }
    const rest = await fetch(new URL("/api/me", url), {
      headers: { authorization: "Basic abc123" },
    });
    expect(rest.status).toBe(401);
  });

  it("caps node bodies and keeps truncated output valid JSON", async () => {
    const c = await connect(SEED_TOKENS.public);
    const H = SEED_IDS.publicProject;
    const nodes = Array.from({ length: 90 }, (_, i) => ({
      type: "claim",
      title: `Bulk finding number ${String(i)}`,
      body: "x".repeat(3000),
    }));
    const sub = await call(c, "submit_contribution", { project_id: H, contribution: { nodes } });
    expect(sub.json.status).toBe("applied");
    const q = await call(c, "query_graph", { project_id: H, limit: 300 });
    expect(q.json).not.toBeNull(); // parses as JSON
    expect(q.text.indexOf('"truncated"')).toBeLessThan(q.text.indexOf('"nodes"'));
    const big = q.json.nodes.filter((n: any) => n.body.length >= 2000);
    expect(big.length).toBeGreaterThan(0);
    expect(big.every((n: any) => n.body.length === 2000 && n.bodyTruncated === true)).toBe(true);
    expect(q.text.length).toBeLessThan(90_300);
    const one = await call(c, "get_graph_node", {
      node_id: Object.values(sub.json.createdNodeIds as Record<string, string>)[0],
    });
    expect(one.json.node.bodyTruncated).toBe(true);
    await c.close();
  });

  it("list_boards / create_ai_board / read by board_id", async () => {
    const c = await connect(SEED_TOKENS.private);
    const lb = await call(c, "list_boards", { project_id: P });
    expect(lb.json.boards.map((b: any) => b.name)).toEqual(
      expect.arrayContaining([
        "Product flow",
        "AI: Product flow",
        "Interview notes",
        "AI: Interview notes",
      ]),
    );
    expect(lb.json.boards.find((b: any) => b.id === HUMAN).ai_board_ids).toEqual([AI]);
    const ok = await call(c, "create_ai_board", {
      project_id: P,
      name: "AI: scratch",
      source_board_ids: [HUMAN],
    });
    expect(ok.isError).toBe(false);
    const newId = ok.json.board.id as string;
    const ops = await call(c, "apply_ai_board_ops", {
      board_id: newId,
      ops: [{ op: "create", element: { type: "rectangle", x: 0, y: 0, width: 50, height: 50 } }],
    });
    expect(ops.isError).toBe(false);
    const rd = await call(c, "read_ai_board", { board_id: newId });
    expect(rd.json.elements).toHaveLength(1);
    expect(rd.json.source_board_ids).toEqual([HUMAN]);
    expect((await call(c, "read_ai_board", { board_id: HUMAN })).json.code).toBe("WRONG_SURFACE");
    expect((await call(c, "read_human_board", { board_id: AI })).json.code).toBe("WRONG_SURFACE");
    expect((await call(c, "read_human_board", { project_id: P })).json.board_id).toBe(HUMAN);
    expect(
      (await call(c, "create_ai_board", { project_id: P, name: "x", source_board_ids: [AI] })).json
        .code,
    ).toBe("SCHEMA");
    expect(
      (
        await call(c, "create_ai_board", {
          project_id: P,
          name: "x",
          source_board_ids: [SEED_IDS.publicHuman],
        })
      ).json.code,
    ).toBe("NOT_FOUND");
    const none = await call(c, "create_ai_board", { project_id: P, name: "own" });
    expect(none.isError).toBeFalsy();
    const empty = await call(c, "create_ai_board", {
      project_id: P,
      name: "own2",
      source_board_ids: [],
    });
    expect(empty.isError).toBeFalsy();
    await c.close();
  });

  it("anonymous list_boards: public ok, private NOT_FOUND", async () => {
    const c = await connect();
    expect(
      (await call(c, "list_boards", { project_id: SEED_IDS.publicProject })).json.boards,
    ).toHaveLength(2);
    expect((await call(c, "list_boards", { project_id: P })).json.code).toBe("NOT_FOUND");
    expect(
      (
        await call(c, "create_ai_board", {
          project_id: SEED_IDS.publicProject,
          name: "x",
          source_board_ids: [SEED_IDS.publicHuman],
        })
      ).isError,
    ).toBe(true);
    await c.close();
  });
});
