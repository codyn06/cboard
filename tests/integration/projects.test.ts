import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AccessService } from "../../packages/access/dist/index.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// #77: any signed-in user creates projects they own (capped at 50) through
// POST /v1/projects, backed by the SECURITY DEFINER function in migration 011.
let w: World;
let api: RunningApi;
let access: AccessService;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
  access = new AccessService(w.db.pool);
});
afterAll(async () => {
  await api.close();
  await w.close();
});

interface Created {
  id: string;
  title: string;
  visibility: string;
}

async function newUser(): Promise<Uuid> {
  const id = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [id, `${id}@example.org`]);
  return id;
}
const create = (user: Uuid, body: unknown) =>
  api.request("POST", "/v1/projects", { login: api.login(user), body });
// The listing behind GET /v1/graph/projects (served by the graph handler, not this API).
const visibleTo = async (user: Uuid) =>
  (await access.listProjects({ kind: "human", id: user })).map((p) => p.id);

describe("project creation", () => {
  it("creates a private project owned by the caller with default boards", async () => {
    const user = await newUser();
    const res = await create(user, { title: "  My project  " });
    expect(res.status).toBe(201);
    expect(res.headers.get("cache-control")).toBe("no-store");
    const created = res.json as Created;
    expect(created).toMatchObject({ title: "My project", visibility: "private" });

    const project = await w.owner.query<{ owner_id: string; visibility: string }>(
      "SELECT owner_id, visibility FROM projects WHERE id=$1",
      [created.id],
    );
    expect(project.rows[0]).toEqual({ owner_id: user, visibility: "private" });
    const members = await w.owner.query(
      "SELECT user_id, role, removed_at FROM project_members WHERE project_id=$1",
      [created.id],
    );
    expect(members.rows).toEqual([{ user_id: user, role: "owner", removed_at: null }]);
    const boards = await w.owner.query<{ surface: string }>(
      "SELECT surface FROM whiteboards WHERE project_id=$1 ORDER BY surface",
      [created.id],
    );
    expect(boards.rows.map((r) => r.surface)).toEqual(["ai", "human"]);
    expect(await visibleTo(user)).toContain(created.id);
  });

  it("keeps private projects from other users and shows public ones", async () => {
    const [alice, bob] = [await newUser(), await newUser()];
    const priv = (await create(alice, { title: "Private" })).json as Created;
    const pub = (await create(alice, { title: "Public", visibility: "public" })).json as Created;
    expect(pub.visibility).toBe("public");
    const seen = await visibleTo(bob);
    expect(seen).not.toContain(priv.id);
    expect(seen).toContain(pub.id);
  });

  it("rejects bad titles and visibility", async () => {
    const user = await newUser();
    for (const body of [
      {},
      { title: "" },
      { title: "   " },
      { title: "x".repeat(201) },
      { title: 5 },
      { title: "ok", visibility: "secret" },
      { title: "ok", visibility: 1 },
    ]) {
      expect((await create(user, body)).status).toBe(400);
    }
    expect((await create(user, { title: "x".repeat(200) })).status).toBe(201);
  });

  it("requires a session and the CSRF token", async () => {
    const user = await newUser();
    expect((await api.request("POST", "/v1/projects", { body: { title: "a" } })).status).toBe(401);
    const noCsrf = await api.request("POST", "/v1/projects", {
      login: api.login(user),
      body: { title: "a" },
      headers: { "x-cboard-csrf": undefined },
    });
    expect(noCsrf.status).toBe(403);
  });

  it("refuses a session principal that has no account", async () => {
    expect((await create(newId(), { title: "ghost" })).status).toBe(403);
  });

  it("caps owned projects at 50", async () => {
    const user = await newUser();
    await w.owner.query(
      `INSERT INTO projects(id,title,visibility,owner_id)
       SELECT gen_random_uuid(), 'p' || g, 'private', $1 FROM generate_series(1, 49) g`,
      [user],
    );
    expect((await create(user, { title: "number 50" })).status).toBe(201);
    const over = await create(user, { title: "number 51" });
    expect(over.status).toBe(409);
    expect(over.json).toMatchObject({ error: { code: "CONFLICT" } });
  });

  it("does not let the runtime role insert projects directly", async () => {
    const user = await newUser();
    await expect(
      w.runtimePool.query("INSERT INTO projects VALUES($1,'direct','private',$2)", [newId(), user]),
    ).rejects.toMatchObject({ code: "42501" });
  });

  it("isolates tokens between a created project and another project", async () => {
    const user = await newUser();
    const a = (await create(user, { title: "A" })).json as Created;
    const b = (await create(user, { title: "B" })).json as Created;
    const issue = async (project: string) => {
      const res = await api.request("POST", `/v1/projects/${project}/tokens`, {
        login: api.login(user),
        body: { label: `agent ${project.slice(0, 4)}`, scopes: ["graph:read"], days: 7 },
      });
      expect(res.status).toBe(201);
      return (res.json as { token: string }).token;
    };
    const [tokenA, tokenB] = [await issue(a.id), await issue(b.id)];

    const principalB = await access.authenticate(`Bearer ${tokenB}`);
    await expect(access.authorize(principalB, b.id, "graph.read")).resolves.toBeTruthy();
    await expect(access.authorize(principalB, a.id, "graph.read")).rejects.toMatchObject({
      status: 404,
    });
    const principalA = await access.authenticate(`Bearer ${tokenA}`);
    await expect(access.authorize(principalA, b.id, "graph.read")).rejects.toMatchObject({
      status: 404,
    });
    await expect(access.authorize(principalA, a.id, "graph.read")).resolves.toBeTruthy();
  });
});
