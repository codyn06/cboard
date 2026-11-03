/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-explicit-any -- test code reads untyped JSON responses */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { ExcalidrawElement } from "../shared/types";
import { keyAfter } from "../server/boards";
import { SEED_IDS, SEED_TOKENS } from "../server/seed";
import { api, connectWs, startServer, type TestServer } from "./helpers";

let srv: TestServer;
beforeAll(async () => {
  srv = await startServer();
});
afterAll(async () => {
  await srv.close();
});

describe("fractional indices", () => {
  it("keyAfter yields strictly increasing keys, including integer overflow", () => {
    let k: string | null = null;
    for (let i = 0; i < 200; i++) {
      const next = keyAfter(k);
      if (k !== null) expect(next > k).toBe(true);
      k = next;
    }
    expect(keyAfter("az")).toBe("b00");
  });

  it("agent-created and seeded elements have valid, increasing indices; client index is kept", async () => {
    const board = SEED_IDS.privateAi;
    const seeded = (await api(srv, `/api/boards/${board}`, { user: "dana" })).json
      .elements as ExcalidrawElement[];
    expect(seeded.every((e) => typeof e.index === "string")).toBe(true);
    const max = seeded
      .map((e) => e.index as string)
      .sort()
      .at(-1) as string;
    const r = await api(srv, `/api/boards/${board}/agent-ops`, {
      token: SEED_TOKENS.private,
      body: {
        ops: [
          { op: "create", element: { type: "rectangle" } },
          { op: "create", element: { type: "rectangle" } },
          { op: "create", element: { type: "rectangle", index: "a0V" } },
        ],
      },
    });
    const [a = "", b = "", c] = (r.json.results as { element: ExcalidrawElement }[]).map(
      (x) => x.element.index as string,
    );
    expect(a > max).toBe(true);
    expect(b > a).toBe(true);
    expect(c).toBe("a0V");
  });
});

describe("permissions push", () => {
  it("pushes permissions when a role changes on a live socket", async () => {
    const ws = await connectWs(srv, SEED_IDS.privateAi, { user: "marco" });
    ws.send({ type: "hello" });
    const snap = await ws.waitFor((m) => m.type === "snapshot");
    expect((snap as any).readOnly).toBe(false);
    const put = await api(srv, `/api/projects/${SEED_IDS.privateProject}/members/marco`, {
      user: "dana",
      method: "PUT",
      body: { role: "viewer" },
    });
    expect(put.status).toBe(200);
    ws.send({ type: "cursor", x: 1, y: 1 });
    const p = await ws.waitFor((m) => m.type === "permissions");
    expect((p as any).readOnly).toBe(true);
    await api(srv, `/api/projects/${SEED_IDS.privateProject}/members/marco`, {
      user: "dana",
      method: "PUT",
      body: { role: "editor" },
    });
    ws.send({ type: "cursor", x: 2, y: 2 });
    await ws.waitFor((m) => m.type === "permissions" && !m.readOnly);
    ws.close();
  });
});
