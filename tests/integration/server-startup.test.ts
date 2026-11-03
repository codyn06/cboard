import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { randomBytes } from "node:crypto";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

let w: World;
const servers: Server[] = [];
async function start(options: Partial<Parameters<typeof createServer>[0]> = {}) {
  const server = createServer({ db: w.db, sessionSecret: randomBytes(48), ...options });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
}
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  for (const server of servers) {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) =>
      server.close((error) => {
        if (error) reject(error);
        else resolve();
      }),
    );
  }
  await w.close();
});
describe("production startup composition", () => {
  it("checks the real runtime database and disables dev minting by default", async () => {
    const origin = await start();
    const health = await fetch(origin + "/healthz");
    expect(health.status).toBe(200);
    expect(await health.json()).toEqual({ ok: true });
    const disabled = await fetch(origin + "/v1/dev/session", {
      method: "POST",
      headers: { origin, "content-type": "application/json" },
      body: JSON.stringify({ principal_id: w.human.id }),
    });
    expect(disabled.status).toBe(404);
  });
  it("returns unavailable when the database pool is closed", async () => {
    const closed = await World.create();
    await closed.close();
    const origin = await start({ db: closed.db });
    expect((await fetch(origin + "/healthz")).status).toBe(503);
  });
  it("runs extension handlers before legacy routes and preserves gated sessions", async () => {
    const token = randomBytes(32).toString("hex");
    const origin = await start({
      devMintToken: token,
      handler: (req, res) => {
        if (req.url !== "/v1/graph/test") return Promise.resolve(false);
        res.writeHead(204).end();
        return Promise.resolve(true);
      },
    });
    expect((await fetch(origin + "/v1/graph/test")).status).toBe(204);
    const mint = (presented: string) =>
      fetch(origin + "/v1/dev/session", {
        method: "POST",
        headers: {
          origin,
          "content-type": "application/json",
          "x-cboard-dev-mint-token": presented,
        },
        body: JSON.stringify({ principal_id: w.human.id }),
      });
    expect((await mint("wrong")).status).toBe(401);
    const minted = await mint(token);
    expect(minted.status).toBe(201);
    const cookie = minted.headers.get("set-cookie")?.split(";")[0];
    if (!cookie) throw new Error("Missing session cookie");
    const response = await fetch(origin + "/v1/session", { headers: { cookie } });
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ principal_id: w.human.id });
    const workspaces = await fetch(origin + "/v1/workspaces", { headers: { cookie } });
    expect(await workspaces.json()).toMatchObject({ workspace_ids: [w.workspace] });
  });
});
