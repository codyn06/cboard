/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/restrict-template-expressions, @typescript-eslint/restrict-plus-operands, @typescript-eslint/no-non-null-assertion -- test code reads untyped JSON responses */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { WebSocket } from "ws";
import type { ExcalidrawElement, ServerMessage } from "../shared/types";
import { humanAccepts } from "../server/boards";
import { SEED_IDS, SEED_TOKENS } from "../server/seed";
import { api, connectWs, sleep, startServer, type TestServer } from "./helpers";

let srv: TestServer;
beforeAll(async () => {
  srv = await startServer();
});
afterAll(async () => {
  await srv.close();
});

const HUMAN = SEED_IDS.privateHuman;
const AI = SEED_IDS.privateAi;
const TOKEN = SEED_TOKENS.private;

async function readEl(boardId: string, id: string): Promise<ExcalidrawElement> {
  const r = await api(srv, `/api/boards/${boardId}`, { user: "dana" });
  const el = (r.json.elements as ExcalidrawElement[]).find((e) => e.id === id);
  if (!el) throw new Error(`no element ${id}`);
  return el;
}

describe("agent writes", () => {
  it("1. refuses any agent write to the human board and changes nothing", async () => {
    const before = (await api(srv, `/api/boards/${HUMAN}`, { user: "dana" })).json;
    const r = await api(srv, `/api/boards/${HUMAN}/agent-ops`, {
      token: TOKEN,
      body: { ops: [{ op: "create", element: { type: "rectangle", x: 1, y: 1 } }] },
    });
    expect(r.status).toBe(403);
    expect(r.json.error.code).toBe("HUMAN_BOARD_READ_ONLY");
    const upd = await api(srv, `/api/boards/${HUMAN}/agent-ops`, {
      token: TOKEN,
      body: { ops: [{ op: "delete", elementId: "fld_h_a", baseVersion: 1 }] },
    });
    expect(upd.json.error.code).toBe("HUMAN_BOARD_READ_ONLY");
    const after = (await api(srv, `/api/boards/${HUMAN}`, { user: "dana" })).json;
    expect(after.seq).toBe(before.seq);
    expect(after.elements).toEqual(before.elements);
  });

  it("2. rejects a stale agent edit and returns the current element", async () => {
    const el = await readEl(AI, "fld_ai_1");
    // Another agent write bumps the version first (a human edit would make the element off-limits to agents).
    const first = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [{ op: "update", elementId: "fld_ai_1", baseVersion: el.version, patch: { x: 999 } }],
      },
    });
    expect(first.json.results[0].status).toBe("applied");
    const r = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [{ op: "update", elementId: "fld_ai_1", baseVersion: el.version, patch: { x: 5 } }],
      },
    });
    expect(r.status).toBe(200);
    const res = r.json.results[0];
    expect(res.status).toBe("rejected");
    expect(res.code).toBe("STALE_ELEMENT");
    expect(res.current.x).toBe(999);
    expect(res.current.version).toBe(el.version + 1);
    // Retrying with the fresh version works and bumps the version.
    const ok = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [
          {
            op: "update",
            elementId: "fld_ai_1",
            baseVersion: res.current.version,
            patch: { x: 5 },
          },
        ],
      },
    });
    expect(ok.json.results[0].status).toBe("applied");
    expect(ok.json.results[0].element.version).toBe(res.current.version + 1);
  });

  it("3. cannot update or delete a human-authored element on the AI board", async () => {
    const el = await readEl(AI, "fld_ai_human");
    const r = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [
          { op: "update", elementId: el.id, baseVersion: el.version, patch: { x: 1 } },
          { op: "delete", elementId: el.id, baseVersion: el.version },
        ],
      },
    });
    expect(r.json.results.map((x: any) => x.code)).toEqual([
      "HUMAN_AUTHORED_ELEMENT",
      "HUMAN_AUTHORED_ELEMENT",
    ]);
    expect(await readEl(AI, el.id)).toEqual(el);
  });

  it("creates elements with defaults, attributed to the agent, and broadcasts them", async () => {
    const ws = await connectWs(srv, AI, { user: "riya" });
    ws.send({ type: "hello" });
    await ws.waitFor((m) => m.type === "snapshot");
    const r = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [
          {
            op: "create",
            element: { type: "text", text: "hi", x: 10, y: 10 },
            derivedFrom: [{ elementId: "fld_h_a", version: 1 }],
          },
          { op: "create", element: { type: "arrow", x: 0, y: 0, width: 50, height: 10 } },
        ],
      },
    });
    const [a, b] = r.json.results;
    expect(a.status).toBe("applied");
    expect(a.element.version).toBe(1);
    expect(a.element.lineHeight).toBe(1.25);
    expect(b.element.points).toEqual([
      [0, 0],
      [50, 10],
    ]);
    const delta = (await ws.waitFor((m) => m.type === "delta")) as Extract<
      ServerMessage,
      { type: "delta" }
    >;
    expect(delta.by.kind).toBe("agent");
    expect(delta.elements).toHaveLength(2);
    const board = (await api(srv, `/api/boards/${AI}`, { user: "dana" })).json;
    expect(board.meta[a.elementId].createdByKind).toBe("agent");
    expect(board.meta[a.elementId].derivedFrom).toEqual([{ elementId: "fld_h_a", version: 1 }]);
    expect(board.digest.untrusted).toBe(true);
    ws.close();
  });

  it("agents cannot touch a board of a project their token is not bound to", async () => {
    const r = await api(srv, `/api/boards/${SEED_IDS.publicAi}/agent-ops`, {
      token: TOKEN,
      body: { ops: [{ op: "create", element: { type: "rectangle" } }] },
    });
    expect(r.status).toBe(404);
  });
});

describe("websocket sync", () => {
  it("4. drops viewer and anonymous ops; applies and broadcasts editor ops", async () => {
    const before = (await api(srv, `/api/boards/${HUMAN}`, { user: "dana" })).json;
    const el = (before.elements as ExcalidrawElement[]).find((e) => e.id === "fld_h_a")!;
    const mutated = { ...el, x: 1234, version: el.version + 1, versionNonce: 11 };

    const viewer = await connectWs(srv, HUMAN, { user: "riya" });
    viewer.send({ type: "hello" });
    const snap = (await viewer.waitFor((m) => m.type === "snapshot")) as Extract<
      ServerMessage,
      { type: "snapshot" }
    >;
    expect(snap.readOnly).toBe(true);
    viewer.send({ type: "ops", elements: [mutated] });
    const err = (await viewer.waitFor((m) => m.type === "error")) as Extract<
      ServerMessage,
      { type: "error" }
    >;
    expect(err.code).toBe("READ_ONLY");

    const anon = await connectWs(srv, SEED_IDS.publicHuman);
    anon.send({ type: "hello" });
    const asnap = (await anon.waitFor((m) => m.type === "snapshot")) as Extract<
      ServerMessage,
      { type: "snapshot" }
    >;
    expect(asnap.readOnly).toBe(true);
    anon.send({ type: "ops", elements: [{ ...asnap.elements[0], version: 99, x: 1 }] });
    expect(((await anon.waitFor((m) => m.type === "error")) as any).code).toBe("READ_ONLY");

    expect((await api(srv, `/api/boards/${HUMAN}`, { user: "dana" })).json.elements).toEqual(
      before.elements,
    );
    expect(srv.store.audit.some((a) => a.kind === "ws.ops.dropped")).toBe(true);

    const editor = await connectWs(srv, HUMAN, { user: "marco" });
    editor.send({ type: "hello" });
    expect(((await editor.waitFor((m) => m.type === "snapshot")) as any).readOnly).toBe(false);
    editor.send({ type: "ops", elements: [mutated] });
    const delta = (await viewer.waitFor((m) => m.type === "delta")) as Extract<
      ServerMessage,
      { type: "delta" }
    >;
    expect(delta.elements[0]?.x).toBe(1234);
    expect(delta.by).toMatchObject({ kind: "human", id: "marco" });
    expect((await readEl(HUMAN, "fld_h_a")).x).toBe(1234);
    for (const c of [viewer, anon, editor]) c.close();
  });

  it("resumes with a delta when hello carries a known lastSeq", async () => {
    const board = (await api(srv, `/api/boards/${HUMAN}`, { user: "dana" })).json;
    const c = await connectWs(srv, HUMAN, { user: "dana" });
    c.send({ type: "hello", lastSeq: board.seq - 1 });
    const d = (await c.waitFor((m) => m.type === "delta")) as Extract<
      ServerMessage,
      { type: "delta" }
    >;
    expect(d.elements.length).toBeGreaterThanOrEqual(1);
    expect(d.you?.userId).toBe("dana");
    expect(d.readOnly).toBe(false);
    c.close();
  });

  it("refuses a private board to anonymous with 404", async () => {
    await expect(connectWs(srv, HUMAN)).rejects.toThrow(/404/);
  });

  it("rejects a foreign Origin for cookie auth", async () => {
    const ws = new WebSocket(`ws://127.0.0.1:${String(srv.port)}/ws/boards/${HUMAN}`, {
      headers: { origin: "http://evil.example", cookie: "mvp_user=dana" },
    });
    const status = await new Promise<number>((resolve) => {
      ws.once("unexpected-response", (_r, res) => {
        resolve(res.statusCode ?? 0);
      });
      ws.once("error", () => undefined);
    });
    expect(status).toBe(403);
  });

  it("closes the socket with 4403 after access is lost (token revoked)", async () => {
    const tmp = await api(srv, `/api/projects/${SEED_IDS.privateProject}/tokens`, {
      user: "dana",
      body: { label: "tmp" },
    });
    expect(tmp.status).toBe(200);
    const c = await connectWs(srv, AI, { token: tmp.json.token });
    c.send({ type: "hello" });
    await c.waitFor((m) => m.type === "snapshot");
    const closed = new Promise<number>((resolve) =>
      c.ws.once("close", (code) => {
        resolve(code);
      }),
    );
    await api(srv, `/api/projects/${SEED_IDS.privateProject}/tokens/${tmp.json.id}/revoke`, {
      user: "dana",
      body: {},
    });
    c.send({ type: "cursor", x: 1, y: 1 });
    expect(await closed).toBe(4403);
  });
});

describe("accept / tie rule", () => {
  it("9. equal version: human beats agent", async () => {
    const el = await readEl(AI, "fld_ai_2");
    const r = await api(srv, `/api/boards/${AI}/agent-ops`, {
      token: TOKEN,
      body: {
        ops: [{ op: "update", elementId: el.id, baseVersion: el.version, patch: { x: 700 } }],
      },
    });
    const agentEl = r.json.results[0].element as ExcalidrawElement;
    expect(agentEl.version).toBe(el.version + 1);
    const ws = await connectWs(srv, AI, { user: "marco" });
    ws.send({ type: "hello" });
    await ws.waitFor((m) => m.type === "snapshot");
    // Same version as the agent edit, any nonce: the human wins.
    ws.send({
      type: "ops",
      elements: [{ ...el, x: 42, version: agentEl.version, versionNonce: 2 ** 31 - 2 }],
    });
    await sleep(150);
    expect((await readEl(AI, el.id)).x).toBe(42);
    // A lower version is rejected and the sender is told the winning version.
    ws.send({ type: "ops", elements: [{ ...el, x: 1, version: 1, versionNonce: 1 }] });
    await ws.waitFor(
      (m) => m.type === "delta" && m.elements.some((e) => e.id === el.id && e.x === 42),
    );
    expect((await readEl(AI, el.id)).x).toBe(42);
    ws.close();
  });

  it("human vs human equal version: lower versionNonce wins", () => {
    const cur = {
      data: { id: "x", type: "rectangle", version: 3, versionNonce: 50, isDeleted: false },
      version: 3,
      versionNonce: 50,
      authorKind: "human" as const,
      authorId: "dana",
      createdByKind: "human" as const,
      seq: 1,
    };
    const inc = (v: number, n: number): ExcalidrawElement => ({
      id: "x",
      type: "rectangle",
      version: v,
      versionNonce: n,
      isDeleted: false,
    });
    expect(humanAccepts(inc(3, 49), cur)).toBe(true);
    expect(humanAccepts(inc(3, 51), cur)).toBe(false);
    expect(humanAccepts(inc(3, 50), cur)).toBe(false);
    expect(humanAccepts(inc(4, 999), cur)).toBe(true);
    expect(humanAccepts(inc(2, 1), cur)).toBe(false);
    expect(humanAccepts(inc(3, 999), { ...cur, authorKind: "agent" })).toBe(true);
  });
});
