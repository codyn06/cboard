// #193: any agent reads a public project without membership, with exactly the anonymous reader's
// rights. Canary coverage of every read path lives in canary-leak.test.ts; this file covers the
// transport (401 only for protected tools), the per-address limit and the denied writes.
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { issueAccessToken } from "@cboard/access";
import { newId } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { DEFAULT_RATE_LIMITS, createServer } from "../../apps/server/dist/index.js";
import { World } from "./harness.js";

let w: World;
let server: Server;
let origin: string;
let now = Date.parse("2026-11-22T00:00:00Z");
let publicProject: string;
let privateProject: string;
let ownToken: string; // member token of a third project, foreign to both projects above
let ownProject: string;

async function seed(visibility: "public" | "private", title: string) {
  const project = newId(),
    user = newId();
  await w.owner.query("INSERT INTO projects VALUES($1,$2,$3,$4)", [
    project,
    title,
    visibility,
    user,
  ]);
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
  const client = newId(),
    grant = newId();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [client, user]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    client,
    project,
    user,
    ["graph:read", "graph:contribute", "graph:context", "board:read", "board:write"],
  ]);
  const { token } = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
  return { project, token };
}

beforeAll(async () => {
  w = await World.create();
  const secret = randomBytes(48);
  server = createServer({
    db: w.db,
    sessionSecret: secret,
    now: () => new Date(now),
    rateLimits: DEFAULT_RATE_LIMITS,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  origin = "http://127.0.0.1:" + String((server.address() as AddressInfo).port);
  publicProject = (await seed("public", "public one")).project;
  privateProject = (await seed("private", "private one")).project;
  const own = await seed("private", "own");
  ownToken = own.token;
  ownProject = own.project;
});
afterAll(async () => {
  server.closeAllConnections();
  await new Promise<void>((resolve) =>
    server.close(() => {
      resolve();
    }),
  );
  await w.close();
});

let rpcId = 0;
/** One raw MCP request; `token` absent means no Authorization header at all. */
async function rpc(method: string, params: unknown, token?: string) {
  const res = await fetch(origin + "/mcp", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      ...(token ? { authorization: "Bearer " + token } : {}),
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: ++rpcId, method, params }),
  });
  const text = await res.text();
  return { res, text };
}
const call = (name: string, args: Record<string, unknown>, token?: string) =>
  rpc("tools/call", { name, arguments: args }, token);

const submitArgs = (project: string) => ({
  project_id: project,
  contribution: {
    contributionId: "pub-" + randomBytes(4).toString("hex"),
    nodes: [
      {
        type: "claim",
        title: "should not land",
        provenance: [{ kind: "url", ref: "https://example.org/x" }],
      },
    ],
  },
});
const nodeCount = async (project: string) =>
  (await w.owner.query("SELECT count(*)::int AS n FROM graph_nodes WHERE project_id=$1", [project]))
    .rows[0] as { n: number };

describe("tokenless and foreign-token MCP reads of a public project", () => {
  for (const [who, token] of [
    ["no token", () => undefined],
    ["a token for another project", () => ownToken],
  ] as const) {
    it(who + ": reads the public project, with no code context", async () => {
      const got = await call("get_project", { project_id: publicProject }, token());
      expect(got.res.status).toBe(200);
      expect(got.text).toContain("public one");
      expect(got.text).toContain('\\"readContext\\":false');
      const q = await call("query_graph", { project_id: publicProject }, token());
      expect(q.res.status).toBe(200);
      expect(q.text).not.toContain("isError");
    });

    it(who + ": gets not found for a private project, and never lists it", async () => {
      const got = await call("get_project", { project_id: privateProject }, token());
      expect(got.res.status).toBe(200);
      expect(got.text).toContain("isError");
      expect(got.text).toContain("not_found");
      expect(got.text).not.toContain("private one");
      const list = await call("list_projects", {}, token());
      // Anonymous readers list public projects; a token lists its own project only.
      if (token() === undefined) expect(list.text).toContain("public one");
      expect(list.text).not.toContain("private one");
    });

    it(who + ": cannot write to a public or a private project", async () => {
      for (const project of [publicProject, privateProject]) {
        const before = await nodeCount(project);
        const r = await call("submit_contribution", submitArgs(project), token());
        // No token: refused at the transport. A foreign token: refused by the access check.
        if (token() === undefined) expect(r.res.status).toBe(401);
        else expect(r.text).toMatch(project === publicProject ? /forbidden/ : /not_found/);
        expect(r.text).not.toContain("applied");
        expect(await nodeCount(project)).toEqual(before);
      }
    });
  }

  it("answers 401 with a Bearer challenge for every protected tool without a token", async () => {
    for (const name of [
      "whoami",
      "submit_contribution",
      "get_contribution_status",
      "create_ai_board",
      "apply_ai_board_ops",
    ]) {
      const r = await call(name, {});
      expect(r.res.status, name).toBe(401);
      expect(r.res.headers.get("www-authenticate"), name).toMatch(/^Bearer /);
    }
    const batch = await fetch(origin + "/mcp", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify([
        {
          jsonrpc: "2.0",
          id: 1,
          method: "tools/call",
          params: { name: "graph_guide", arguments: {} },
        },
        { jsonrpc: "2.0", id: 2, method: "tools/call", params: { name: "whoami", arguments: {} } },
      ]),
    });
    expect(batch.status).toBe(401);
  });

  it("serves initialize and tools/list without a token", async () => {
    const init = await rpc("initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "t", version: "1" },
    });
    expect(init.res.status).toBe(200);
    const list = await rpc("tools/list", {});
    expect(list.res.status).toBe(200);
    expect(list.text).toContain("query_graph");
  });

  it("keeps 401 for an invalid token, never downgrading it to anonymous", async () => {
    const bad = "cbp_" + "a".repeat(43);
    for (const name of ["get_project", "whoami"]) {
      const r = await call(name, { project_id: publicProject }, bad);
      expect(r.res.status, name).toBe(401);
    }
  });

  it("a valid token still passes protected tools for its own project", async () => {
    const who = await call("whoami", {}, ownToken);
    expect(who.res.status).toBe(200);
    expect(who.text).toContain(ownProject);
  });

  it("rejects malformed tokenless JSON with 400", async () => {
    const res = await fetch(origin + "/mcp", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: "{nope",
    });
    expect(res.status).toBe(400);
  });
});

describe("tokenless MCP rate limit (60 per minute per address)", () => {
  it("returns 429 with Retry-After after 60 calls, then resets; token calls are separate", async () => {
    now += 10 * 60_000; // a fresh window, whatever ran before
    let used = 0;
    for (; used < 60; used++) {
      const r = await call("graph_guide", {});
      expect(r.res.status, "call " + String(used + 1)).toBe(200);
    }
    const limited = await call("graph_guide", {});
    expect(limited.res.status).toBe(429);
    expect(Number(limited.res.headers.get("retry-after"))).toBeGreaterThan(0);
    // A token has its own allowance: a foreign-token read still works.
    const withToken = await call("get_project", { project_id: publicProject }, ownToken);
    expect(withToken.res.status).toBe(200);
    now += 61_000;
    expect((await call("graph_guide", {})).res.status).toBe(200);
  });
});

describe("tokenless transport guards (#193 review)", () => {
  it("every registered tool is either an explicit public read or answers 401 without a token", async () => {
    now += 120_000; // fresh rate-limit window
    const listed = await rpc("tools/list", {});
    const names = (
      JSON.parse(listed.text) as { result: { tools: { name: string }[] } }
    ).result.tools.map((t) => t.name);
    const PUBLIC_READS = new Set([
      "list_projects",
      "get_project",
      "list_boards",
      "read_human_board",
      "read_ai_board",
      "render_board_snapshot",
      "query_graph",
      "query_graph_edges",
      "get_graph_node",
      "graph_paths",
      "graph_changed_since",
      "graph_activity",
      "graph_health",
      "graph_guide",
      "render_view",
    ]);
    const unknown = names.filter((n) => !PUBLIC_READS.has(n));
    for (const name of unknown) {
      now += 2_000; // stay inside the per-minute allowance
      const { res } = await call(name, { project_id: publicProject });
      expect(res.status, name + " must need a token").toBe(401);
    }
  });

  it("rejects a JSON-RPC batch from a tokenless caller", async () => {
    now += 120_000;
    const res = await fetch(origin + "/mcp", {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
      },
      body: JSON.stringify([
        { jsonrpc: "2.0", id: 1, method: "tools/list", params: {} },
        { jsonrpc: "2.0", id: 2, method: "tools/list", params: {} },
      ]),
    });
    expect(res.status).toBe(400);
  });
});
