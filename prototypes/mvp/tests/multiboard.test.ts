/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/no-unsafe-argument, @typescript-eslint/restrict-template-expressions -- test code reads untyped JSON responses */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { SEED_IDS, SEED_TOKENS } from "../server/seed";
import { api, connectWs, startServer, type TestServer } from "./helpers";

let srv: TestServer;
beforeAll(async () => {
  srv = await startServer();
});
afterAll(async () => {
  await srv.close();
});

const P = SEED_IDS.privateProject;
const H = SEED_IDS.privateHuman;
const AI = SEED_IDS.privateAi;
const tok = SEED_TOKENS.private;

const mk = (user: string, body: unknown) => api(srv, `/api/projects/${P}/boards`, { user, body });

describe("multiple boards", () => {
  it("seeds names, sources and detail fields", async () => {
    const d = await api(srv, `/api/projects/${P}`, { user: "dana" });
    const names = d.json.boards.map((b: any) => b.name);
    expect(names).toEqual(
      expect.arrayContaining([
        "Product flow",
        "AI: Product flow",
        "Interview notes",
        "AI: Interview notes",
      ]),
    );
    const ai = d.json.boards.find((b: any) => b.id === AI);
    expect(ai.sourceBoardIds).toEqual([H]);
    expect(ai.archived).toBe(false);
    expect(ai.createdBy.kind).toBe("agent");
  });

  it("editor creates human and ai boards; viewer and anonymous cannot", async () => {
    const h = await mk("marco", { surface: "human", name: "  Brainstorm  " });
    expect(h.status).toBe(200);
    expect(h.json.name).toBe("Brainstorm");
    const a = await mk("marco", {
      surface: "ai",
      name: "AI: brainstorm",
      sourceBoardIds: [h.json.id],
    });
    expect(a.status).toBe(200);
    expect(a.json.sourceBoardIds).toEqual([h.json.id]);
    expect((await mk("riya", { surface: "human", name: "nope" })).status).toBe(403);
    expect(
      (
        await api(srv, `/api/projects/${SEED_IDS.publicProject}/boards`, {
          body: { surface: "human", name: "x" },
        })
      ).status,
    ).toBe(401);
    expect(
      (await api(srv, `/api/projects/${P}/boards`, { body: { surface: "human", name: "x" } }))
        .status,
    ).toBe(404);
  });

  it("agent creates AI boards only, with valid human sources", async () => {
    const url = `/api/projects/${P}/boards`;
    const ok = await api(srv, url, {
      token: tok,
      body: { surface: "ai", name: "AI: agent", sourceBoardIds: [H] },
    });
    expect(ok.status).toBe(200);
    expect(ok.json.createdBy.kind).toBe("agent");
    const own = await api(srv, url, { token: tok, body: { surface: "ai", name: "AI: own" } });
    expect(own.status).toBe(200);
    expect(own.json.sourceBoardIds ?? []).toEqual([]);
    const own2 = await api(srv, url, {
      token: tok,
      body: { surface: "ai", name: "AI: own2", sourceBoardIds: [] },
    });
    expect(own2.status).toBe(200);
    expect(
      (
        await api(srv, url, {
          token: tok,
          body: { surface: "ai", name: "x", sourceBoardIds: [AI] },
        })
      ).json.error.code,
    ).toBe("SCHEMA");
    expect(
      (
        await api(srv, url, {
          token: tok,
          body: { surface: "ai", name: "x", sourceBoardIds: [SEED_IDS.publicHuman] },
        })
      ).json.error.code,
    ).toBe("NOT_FOUND");
    expect(
      (
        await api(srv, url, {
          token: tok,
          body: { surface: "ai", name: "x", sourceBoardIds: ["nope"] },
        })
      ).json.error.code,
    ).toBe("NOT_FOUND");
    expect(
      (await api(srv, url, { token: tok, body: { surface: "human", name: "x" } })).json.error.code,
    ).toBe("HUMAN_BOARD_READ_ONLY");
    const ops = await api(srv, `/api/boards/${ok.json.id}/agent-ops`, {
      token: tok,
      body: { ops: [{ op: "create", element: { type: "rectangle", x: 0, y: 0 } }] },
    });
    expect(ops.status).toBe(200);
  });

  it("agent rename: own AI boards only; never archive; never human boards", async () => {
    const mine = (
      await api(srv, `/api/projects/${P}/boards`, {
        token: tok,
        body: { surface: "ai", name: "AI: mine", sourceBoardIds: [H] },
      })
    ).json;
    const patch = (id: string, body: unknown) =>
      api(srv, `/api/boards/${id}`, { token: tok, method: "PATCH", body });
    expect((await patch(mine.id, { name: "AI: renamed" })).json.name).toBe("AI: renamed");
    expect((await patch(mine.id, { archived: true })).json.error.code).toBe("FORBIDDEN");
    expect((await patch(AI, { name: "hijack" })).json.error.code).toBe("FORBIDDEN");
    const h = await patch(H, { name: "hijack" });
    expect(h.status).toBe(403);
    expect(h.json.error.code).toBe("HUMAN_BOARD_READ_ONLY");
    expect((await patch(H, { archived: true })).json.error.code).toBe("HUMAN_BOARD_READ_ONLY");
  });

  it("viewer cannot rename or archive; editor can", async () => {
    const b = (await mk("dana", { surface: "human", name: "Temp" })).json;
    const patch = (user: string, body: unknown) =>
      api(srv, `/api/boards/${b.id}`, { user, method: "PATCH", body });
    expect((await patch("riya", { name: "x" })).status).toBe(403);
    expect((await patch("marco", { name: "Temp 2" })).json.name).toBe("Temp 2");
    expect((await patch("marco", { archived: true })).json.archived).toBe(true);
  });

  it("archived boards: hidden by default, readable, not writable (REST, WS, agent)", async () => {
    const h = (await mk("dana", { surface: "human", name: "To archive" })).json;
    const a = (
      await api(srv, `/api/projects/${P}/boards`, {
        token: tok,
        body: { surface: "ai", name: "AI: to archive", sourceBoardIds: [h.id] },
      })
    ).json;
    await api(srv, `/api/boards/${h.id}`, {
      user: "dana",
      method: "PATCH",
      body: { archived: true },
    });
    await api(srv, `/api/boards/${a.id}`, {
      user: "dana",
      method: "PATCH",
      body: { archived: true },
    });
    const def = (await api(srv, `/api/projects/${P}/boards`, { user: "dana" })).json.boards.map(
      (x: any) => x.id,
    );
    expect(def).not.toContain(h.id);
    expect(def).not.toContain(a.id);
    const all = (
      await api(srv, `/api/projects/${P}/boards?archived=1`, { user: "dana" })
    ).json.boards.map((x: any) => x.id);
    expect(all).toEqual(expect.arrayContaining([h.id, a.id]));
    expect((await api(srv, `/api/boards/${h.id}`, { user: "dana" })).status).toBe(200);
    const ops = await api(srv, `/api/boards/${a.id}/agent-ops`, {
      token: tok,
      body: { ops: [{ op: "create", element: { type: "rectangle" } }] },
    });
    expect(ops.json.error.code).toBe("BOARD_ARCHIVED");
    const ws = await connectWs(srv, h.id, { user: "dana" });
    ws.send({ type: "hello" });
    const snap = await ws.waitFor((m) => m.type === "snapshot");
    expect((snap as any).readOnly).toBe(true);
    ws.send({
      type: "ops",
      elements: [
        {
          id: "x1",
          type: "rectangle",
          version: 1,
          versionNonce: 1,
          isDeleted: false,
          x: 0,
          y: 0,
          width: 10,
          height: 10,
        },
      ],
    });
    await ws.waitFor((m) => m.type === "error");
    expect(srv.store.boardElements(h.id).x1).toBeUndefined();
    ws.close();
    await api(srv, `/api/boards/${h.id}`, {
      user: "dana",
      method: "PATCH",
      body: { archived: false },
    });
    expect(
      (await api(srv, `/api/projects/${P}/boards`, { user: "dana" })).json.boards.map(
        (x: any) => x.id,
      ),
    ).toContain(h.id);
  });

  it("cannot archive the last human board", async () => {
    const proj = SEED_IDS.publicProject;
    const list = (await api(srv, `/api/projects/${proj}/boards`, { user: "dana" })).json.boards;
    const human = list.find((b: any) => b.surface === "human");
    const r = await api(srv, `/api/boards/${human.id}`, {
      user: "dana",
      method: "PATCH",
      body: { archived: true },
    });
    expect(r.status).toBe(409);
    expect(r.json.error.code).toBe("LAST_HUMAN_BOARD");
    const ai = list.find((b: any) => b.surface === "ai");
    expect(
      (
        await api(srv, `/api/boards/${ai.id}`, {
          user: "dana",
          method: "PATCH",
          body: { archived: true },
        })
      ).json.archived,
    ).toBe(true);
  });

  it("anonymous: list on public works, on private is NOT_FOUND", async () => {
    expect((await api(srv, `/api/projects/${SEED_IDS.publicProject}/boards`)).status).toBe(200);
    expect((await api(srv, `/api/projects/${P}/boards`)).status).toBe(404);
  });

  it("WS works per board and collaborators see edits on a new board", async () => {
    const b = (await mk("dana", { surface: "human", name: "Live" })).json;
    const d = await connectWs(srv, b.id, { user: "dana" });
    const m = await connectWs(srv, b.id, { user: "marco" });
    d.send({ type: "hello" });
    m.send({ type: "hello" });
    await d.waitFor((x) => x.type === "snapshot");
    await m.waitFor((x) => x.type === "snapshot");
    d.send({
      type: "ops",
      elements: [
        {
          id: "live1",
          type: "rectangle",
          version: 1,
          versionNonce: 1,
          isDeleted: false,
          x: 0,
          y: 0,
          width: 10,
          height: 10,
        },
      ],
    });
    const delta = await m.waitFor((x) => x.type === "delta");
    expect((delta as any).elements[0].id).toBe("live1");
    expect(srv.store.boardElements(H).live1).toBeUndefined();
    d.close();
    m.close();
  });
});
