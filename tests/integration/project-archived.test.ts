/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from successful fixture writes. */
import { generateKeyPairSync, randomBytes } from "node:crypto";
import { AccessService, issueAccessToken } from "@cboard/access";
import { boardAccess } from "../../packages/board-sync/src/store.js";
import { newId, type Uuid } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import type { Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createServer } from "../../apps/server/dist/index.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { isProjectArchived } from "@cboard/postgres";
import { World } from "./harness.js";

// #92 ticket 02: an archived project keeps reads and refuses every write with PROJECT_ARCHIVED.
let w: World;
let api: RunningApi;
let server: Server;
let mcpUrl: URL;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w, {
    deviceLimits: {
      startPerMinute: 1000,
      pollPerMinute: 1000,
      sessionPerMinute: 1000,
      perCodePerMinute: 1000,
    },
  });
  const secret = randomBytes(48);
  server = createServer({
    db: w.db,
    sessionSecret: secret,
    handler: createGraphHandler({ pool: w.runtimePool, sessionSecret: secret }),
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  mcpUrl = new URL(`http://127.0.0.1:${String((server.address() as AddressInfo).port)}/mcp`);
});
afterAll(async () => {
  server.closeAllConnections();
  await new Promise<void>((r) => {
    server.close(() => {
      r();
    });
  });
  await api.close();
  await w.close();
});

const source = [{ kind: "url" as const, ref: "https://example.org/requirements" }];
const contribution = (title: string) => ({
  contributionId: newId(),
  nodes: [{ type: "claim", title, body: "text", provenance: source }],
});

async function setup(visibility: "private" | "public" = "private") {
  const owner = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [owner, `${owner}@example.org`]);
  const created = await api.request("POST", "/v1/projects", {
    login: api.login(owner),
    body: { title: "Archived guard", visibility },
  });
  expect(created.status).toBe(201);
  const project = (created.json as { id: string }).id;
  const boards = (
    await w.owner.query<{ id: string; surface: string }>(
      "SELECT id, surface FROM whiteboards WHERE project_id=$1",
      [project],
    )
  ).rows;
  const human = boards.find((b) => b.surface === "human")!.id;
  const ai = boards.find((b) => b.surface === "ai")!.id;
  const clientId = newId();
  const grant = newId();
  await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'archived test')", [clientId, owner]);
  await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    clientId,
    project,
    owner,
    ["graph:read", "graph:contribute", "graph:context", "board:read", "board:write"],
  ]);
  const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3_600_000));
  const mcp = new Client({ name: "archived-test", version: "1" });
  await mcp.connect(
    new StreamableHTTPClientTransport(mcpUrl, {
      requestInit: { headers: { authorization: `Bearer ${pat.token}` } },
    }),
  );
  const call = async (name: string, args: Record<string, unknown>) => {
    const r = await mcp.callTool({ name, arguments: args });
    const text = (r.content as { type: string; text: string }[]).find((c) => c.type === "text");
    return { isError: r.isError === true, text: text?.text ?? "" };
  };
  const archive = () =>
    api.request("POST", `/v1/projects/${project}/archive`, { login: api.login(owner) });
  const restore = () =>
    api.request("POST", `/v1/projects/${project}/restore`, { login: api.login(owner) });
  return { owner, project, human, ai, pat, mcp, call, archive, restore };
}

describe("writes are refused with PROJECT_ARCHIVED", () => {
  it("refuses graph contributions and AI-board writes over MCP; reads keep working", async () => {
    const f = await setup();
    const before = await f.call("submit_contribution", {
      project_id: f.project,
      contribution: contribution("Before archive"),
    });
    expect(before.isError, before.text).toBe(false);
    expect((await f.archive()).status).toBe(200);

    const submit = await f.call("submit_contribution", {
      project_id: f.project,
      contribution: contribution("After archive"),
    });
    expect(submit.isError).toBe(true);
    expect(JSON.parse(submit.text)).toMatchObject({ code: "PROJECT_ARCHIVED" });
    const op = {
      op: "create",
      base_version: 0,
      element: { type: "rectangle", x: 0, y: 0, width: 1, height: 1 },
    };
    for (const [name, args] of [
      ["create_ai_board", { project_id: f.project, name: "Nope", source_board_ids: [f.human] }],
      ["apply_ai_board_ops", { project_id: f.project, board_id: f.ai, ops: [op] }],
    ] as const) {
      const r = await f.call(name, args);
      expect(r.isError, name).toBe(true);
      expect(JSON.parse(r.text), name).toMatchObject({ code: "PROJECT_ARCHIVED" });
    }

    for (const [name, args] of [
      ["query_graph", { project_id: f.project }],
      ["get_project", { project_id: f.project }],
      ["list_boards", { project_id: f.project }],
      ["read_ai_board", { project_id: f.project, board_id: f.ai }],
      ["graph_changed_since", { project_id: f.project, revision: 0 }],
    ] as const) {
      const r = await f.call(name, args);
      expect(r.isError, `${name}: ${r.text}`).toBe(false);
    }
    expect((await f.call("query_graph", { project_id: f.project })).text).toContain(
      "Before archive",
    );
    await f.mcp.close();
  });

  it("restore re-enables writes", async () => {
    const f = await setup();
    await f.archive();
    const refused = await f.call("submit_contribution", {
      project_id: f.project,
      contribution: contribution("x"),
    });
    expect(refused.isError).toBe(true);
    expect((await f.restore()).status).toBe(200);
    const again = await f.call("submit_contribution", {
      project_id: f.project,
      contribution: contribution("After restore"),
    });
    expect(again.isError, again.text).toBe(false);
    await f.mcp.close();
  });

  it("refuses token issue and device-flow approval, but not reads", async () => {
    const f = await setup();
    await f.archive();
    const issued = await api.request("POST", `/v1/projects/${f.project}/tokens`, {
      login: api.login(f.owner),
      body: { label: "late", scopes: ["graph:read"], days: 7 },
    });
    expect(issued.status).toBe(409);
    expect(issued.json).toMatchObject({ error: { code: "PROJECT_ARCHIVED" } });
    const listed = await api.request("GET", `/v1/projects/${f.project}/tokens`, {
      login: api.login(f.owner),
    });
    expect(listed.status).toBe(200);

    const keys = generateKeyPairSync("x25519");
    const started = await api.request("POST", "/v1/device/code", {
      body: { client_public_key: keys.publicKey.export({ format: "jwk" }).x },
      headers: { origin: undefined },
    });
    const userCode = (started.json as { user_code: string }).user_code;
    const approved = await api.request("POST", "/v1/device/approve", {
      login: api.login(f.owner),
      body: { user_code: userCode, project_id: f.project },
    });
    expect(approved.status).toBe(409);
    expect(approved.json).toMatchObject({ error: { code: "PROJECT_ARCHIVED" } });
    await f.mcp.close();
  });

  it("refuses invitations, board writes and board creation in the database", async () => {
    const f = await setup();
    await f.archive();
    const outcome = (sql: string, args: unknown[]) =>
      w.runtimePool.query(sql, args).then(
        () => "ok",
        (e: unknown) => (e as { code?: string }).code,
      );
    const invite = await outcome("SELECT cboard_invite($1,$2,$3,'viewer',interval '1 day',$4)", [
      f.owner,
      f.project,
      "late@example.org",
      newId(),
    ]);
    expect(invite).toBe("CB451");
    const raced = await w.runtimePool
      .query("SELECT cboard_invite($1,$2,$3,'viewer',interval '1 day',$4)", [
        f.owner,
        f.project,
        "late2@example.org",
        newId(),
      ])
      .catch((e: unknown) => e);
    expect(isProjectArchived(raced)).toBe(true);
    expect(isProjectArchived(new Error("x"))).toBe(false);
    const create = await outcome(
      "INSERT INTO whiteboards(id,project_id,surface,name,created_by,created_by_kind) VALUES($1,$2,'ai','b',$3,'system')",
      [newId(), f.project, f.owner],
    );
    expect(create).toBe("CB451");
    expect(await outcome("UPDATE whiteboards SET name='renamed' WHERE id=$1", [f.ai])).toBe(
      "CB451",
    );
    await f.restore();
    expect(await outcome("UPDATE whiteboards SET name='renamed' WHERE id=$1", [f.ai])).toBe("ok");
    await f.mcp.close();
  });

  it("downgrades human-board edit access to read for members", async () => {
    const f = await setup();
    expect((await boardAccess(w.runtimePool, f.human, f.owner))?.mode).toBe("edit");
    await f.archive();
    expect((await boardAccess(w.runtimePool, f.human, f.owner))?.mode).toBe("read");
    await f.restore();
    expect((await boardAccess(w.runtimePool, f.human, f.owner))?.mode).toBe("edit");
    await f.mcp.close();
  });
});

describe("listing and visibility", () => {
  it("marks archived in list_projects and the web project list; anonymous sees nothing", async () => {
    const f = await setup("public");
    const listed = async () =>
      (
        JSON.parse((await f.call("list_projects", {})).text) as {
          data: { id: string; archived: boolean }[];
        }
      ).data;
    const webList = async (user: Uuid) =>
      (
        (await api.request("GET", "/v1/device/projects", { login: api.login(user) })).json as {
          projects: { id: string; archived: boolean }[];
        }
      ).projects;
    expect((await listed()).find((p) => p.id === f.project)).toMatchObject({ archived: false });
    expect((await webList(f.owner)).find((p) => p.id === f.project)).toMatchObject({
      archived: false,
    });

    await f.archive();
    expect((await listed()).find((p) => p.id === f.project)).toMatchObject({ archived: true });
    expect((await webList(f.owner)).find((p) => p.id === f.project)).toMatchObject({
      archived: true,
    });

    const access = new AccessService(w.runtimePool);
    const anonymous = { kind: "anonymous" } as const;
    expect((await access.listProjects(anonymous)).map((p) => p.id)).not.toContain(f.project);
    await expect(access.authorize(anonymous, f.project, "graph.read")).rejects.toMatchObject({
      status: 404,
    });
    await f.restore();
    await expect(access.authorize(anonymous, f.project, "graph.read")).resolves.toMatchObject({
      archived: false,
    });
    await f.mcp.close();
  });
});
