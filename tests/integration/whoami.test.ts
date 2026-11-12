import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { World } from "./harness.js";

// #130: whoami tells a client which project, role, scopes and lifetime its token has.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const DAY = 86_400_000;
async function fixture(opts: { role?: string; scopes: string[]; lifetimeMs: number }) {
  const project = newId(),
    user = newId(),
    agent = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,'whoami project','private',$2)", [
    project,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [
    project,
    user,
    opts.role ?? "owner",
  ]);
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'test')", [agent, user]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    agent,
    project,
    user,
    opts.scopes,
  ]);
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + opts.lifetimeMs));
  const access = new AccessService(w.runtimePool);
  return { project, pat, access, principal: await access.authenticate(`Bearer ${pat.token}`) };
}

describe("whoami", () => {
  it("describes a write token", async () => {
    const f = await fixture({
      scopes: ["graph:read", "graph:contribute", "graph:context"],
      lifetimeMs: 30 * DAY + 3600_000,
    });
    const me = await f.access.whoami(f.principal);
    expect(me).toMatchObject({
      project: { id: f.project, title: "whoami project" },
      role: "owner",
      scopes: ["graph:read", "graph:contribute", "graph:context"],
      daysRemaining: 30,
      readOnly: false,
    });
    expect(new Date(me.expiresAt).toISOString()).toBe(me.expiresAt);
  });

  it("flags a viewer's read-only token", async () => {
    const f = await fixture({ role: "viewer", scopes: ["graph:read"], lifetimeMs: 10 * DAY });
    expect(await f.access.whoami(f.principal)).toMatchObject({ role: "viewer", readOnly: true });
  });

  it("floors daysRemaining for a near-expiry token", async () => {
    const f = await fixture({ scopes: ["graph:read"], lifetimeMs: 3600_000 });
    expect((await f.access.whoami(f.principal)).daysRemaining).toBe(0);
  });

  it("rejects a revoked or expired token", async () => {
    const f = await fixture({ scopes: ["graph:read"], lifetimeMs: DAY });
    await w.owner.query("UPDATE access_tokens SET revoked_at=now() WHERE id=$1", [f.pat.tokenId]);
    await expect(f.access.whoami(f.principal)).rejects.toMatchObject({ status: 401 });
    const g = await fixture({ scopes: ["graph:read"], lifetimeMs: DAY });
    await w.owner.query("UPDATE access_tokens SET expires_at=now() WHERE id=$1", [g.pat.tokenId]);
    await expect(g.access.whoami(g.principal)).rejects.toMatchObject({ status: 401 });
    await expect(g.access.whoami({ kind: "anonymous" })).rejects.toMatchObject({ status: 401 });
  });

  it("is served over HTTP and MCP", async () => {
    const f = await fixture({ scopes: ["graph:read"], lifetimeMs: 5 * DAY + 3600_000 });
    const secret = randomBytes(48);
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const headers = { authorization: `Bearer ${f.pat.token}` };
    const client = new Client({ name: "whoami-test", version: "1" });
    try {
      const res = await fetch(`${base}/v1/graph/whoami`, { headers });
      expect(res.status).toBe(200);
      expect(await res.json()).toMatchObject({
        project: { id: f.project },
        scopes: ["graph:read"],
        daysRemaining: 5,
        readOnly: true,
      });
      expect((await fetch(`${base}/v1/graph/whoami`)).status).toBe(401);

      await client.connect(
        new StreamableHTTPClientTransport(new URL(`${base}/mcp`), { requestInit: { headers } }),
      );
      expect((await client.listTools()).tools.map((t) => t.name)).toContain("whoami");
      const call = await client.callTool({ name: "whoami", arguments: {} });
      expect(call.isError).not.toBe(true);
      const text = (call.content as { type: string; text?: string }[]).find(
        (c) => c.type === "text",
      );
      expect(text?.text).toContain('"daysRemaining":5');
    } finally {
      await client.close();
      server.close();
    }
  });
});
