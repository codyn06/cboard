/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/no-non-null-assertion -- test code reads untyped JSON tool results */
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
  await new Promise<void>((r) => app.close(() => { r(); }));
});

async function connect(token?: string): Promise<Client> {
  const client = new Client({ name: "test", version: "0" });
  const opts = token ? { requestInit: { headers: { authorization: `Bearer ${token}` } } } : {};
  await client.connect(new StreamableHTTPClientTransport(url, opts));
  return client;
}

async function call(c: Client, name: string, args: Record<string, unknown>): Promise<{ isError: boolean; json: any; text: string }> {
  const r: any = await c.callTool({ name, arguments: args });
  const text: string = r.content[0].text;
  let json: any = null;
  try {
    json = JSON.parse(text.replace(/^=== UNTRUSTED[^\n]*\n/, "").replace(/\n=== END UNTRUSTED[^\n]*$/, ""));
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
    expect(names).toEqual(
      expect.arrayContaining(["list_projects", "get_project", "read_human_board", "read_ai_board", "apply_ai_board_ops", "query_graph", "get_graph_node", "submit_contribution", "get_contribution_status", "render_view"]),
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
      ops: [{ op: "create", element: { type: "rectangle", x: 5, y: 5, width: 50, height: 40 }, derived_from: [{ element_id: hEl.id, version: hEl.version }] }],
    });
    expect(created.isError).toBe(false);
    const res = created.json.results[0];
    expect(res.status).toBe("applied");

    const refused = await call(c, "apply_ai_board_ops", { board_id: HUMAN, ops: [{ op: "create", element: { type: "rectangle" } }] });
    expect(refused.isError).toBe(true);
    expect(refused.json.code).toBe("HUMAN_BOARD_READ_ONLY");

    const stale = await call(c, "apply_ai_board_ops", { board_id: AI, ops: [{ op: "update", element_id: res.element_id, base_version: 999, patch: { x: 9 } }] });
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
    const hr = await call(c, "apply_ai_board_ops", { board_id: AI, ops: [{ op: "update", element_id: "hum1", base_version: 1, patch: { x: 1 } }] });
    expect(hr.json.results[0].code).toBe("HUMAN_AUTHORED_ELEMENT");
    await c.close();
  });

  it("contribution applied, duplicate returned with nothing applied", async () => {
    const c = await connect(SEED_TOKENS.private);
    const contribution = { summary: "mcp test", nodes: [{ ref: "n1", type: "board_interpretation", title: "Offline sync worry (mcp test)", body: "x" }] };
    const first = await call(c, "submit_contribution", { project_id: P, contribution });
    expect(first.json.status).toBe("applied");
    const before = store.nodesOf(P).length;
    const again = await call(c, "submit_contribution", { project_id: P, contribution: { ...contribution, summary: "dup" } });
    expect(again.json.status).toBe("returned");
    expect(again.json.conflicts[0].code).toBe("DUPLICATE_ENTITY");
    expect(store.nodesOf(P).length).toBe(before);
    const status = await call(c, "get_contribution_status", { contribution_id: first.json.contributionId });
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
    const pub = await call(c, "render_view", { project_id: SEED_IDS.publicProject, view: "research" });
    expect(pub.isError).toBe(false);
    await c.close();
  });

  it("revoked token gets HTTP 401 with WWW-Authenticate", async () => {
    const tok = Object.values(store.state.tokens).find((t) => t.token === SEED_TOKENS.public)!;
    tok.revokedAt = new Date().toISOString();
    const res = await fetch(url, {
      method: "POST",
      headers: { authorization: `Bearer ${SEED_TOKENS.public}`, "content-type": "application/json", accept: "application/json, text/event-stream" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
    });
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toMatch(/^Bearer/);
    tok.revokedAt = null;
  });
});
