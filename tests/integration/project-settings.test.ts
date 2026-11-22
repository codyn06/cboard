/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from successful fixture writes. */
import { AccessService, issueAccessToken } from "@cboard/access";
import { createSupabaseVerifier } from "@cboard/api";
import { newId, type Uuid } from "@cboard/contracts";
import { ContributionService, GraphReader } from "@cboard/graph";
import { createLocalJWKSet } from "jose";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// Settings (owner decision 2026-11-22): rename, public/private switch, own display name, backed by
// the SECURITY DEFINER functions in migration 022. Human session only.
let w: World;
let api: RunningApi;
let authedApi: RunningApi;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
  authedApi = await startApi(w, {
    auth: {
      verifier: createSupabaseVerifier({
        issuer: "https://test.supabase.co/auth/v1",
        jwks: createLocalJWKSet({ keys: [] }),
      }),
      publicConfig: {
        supabaseUrl: "https://test.supabase.co",
        publishableKey: "k",
        emailSignIn: false,
      },
    },
  });
});
afterAll(async () => {
  await authedApi.close();
  await api.close();
  await w.close();
});

async function newUser(): Promise<Uuid> {
  const id = newId();
  await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [id, `${id}@example.org`]);
  return id;
}
async function newProject(
  owner: Uuid,
  title = "Settings",
  visibility = "private",
): Promise<string> {
  const res = await api.request("POST", "/v1/projects", {
    login: api.login(owner),
    body: { title, visibility },
  });
  expect(res.status).toBe(201);
  return (res.json as { id: string }).id;
}
async function member(project: string, role: string): Promise<Uuid> {
  const id = await newUser();
  await w.owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [project, id, role]);
  return id;
}
const rename = (user: Uuid | null, project: string, body: unknown) =>
  api.request("POST", `/v1/projects/${project}/rename`, {
    ...(user ? { login: api.login(user) } : {}),
    body,
  });
const setVis = (user: Uuid | null, project: string, body: unknown) =>
  api.request("POST", `/v1/projects/${project}/visibility`, {
    ...(user ? { login: api.login(user) } : {}),
    body,
  });
const setName = (user: Uuid | null, body: unknown, a = api) =>
  a.request("POST", "/v1/account/display-name", {
    ...(user ? { login: a.login(user) } : {}),
    body,
  });
const archive = (user: Uuid, project: string) =>
  api.request("POST", `/v1/projects/${project}/archive`, { login: api.login(user) });
const restore = (user: Uuid, project: string) =>
  api.request("POST", `/v1/projects/${project}/restore`, { login: api.login(user) });
const row = async (project: string) =>
  (
    await w.owner.query<{ title: string; visibility: string; archived_visibility: string | null }>(
      "SELECT title, visibility, archived_visibility FROM projects WHERE id=$1",
      [project],
    )
  ).rows[0]!;
const events = async (project: string) =>
  (
    await w.owner.query<{
      action: string;
      project_name: string;
      actor_id: string;
      old_value: string | null;
      new_value: string | null;
    }>(
      "SELECT action, project_name, actor_id, old_value, new_value FROM project_lifecycle_events WHERE project_id=$1 ORDER BY at, id",
      [project],
    )
  ).rows;

describe("rename", () => {
  it("lets the owner and an admin rename, trimmed, and logs old and new name", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Before");
    const admin = await member(project, "admin");
    const a = await rename(owner, project, { title: "  After  " });
    expect(a.status).toBe(200);
    expect(a.json).toEqual({ title: "After" });
    expect((await rename(admin, project, { title: "x".repeat(200) })).status).toBe(200);
    expect((await row(project)).title).toBe("x".repeat(200));
    expect(await events(project)).toEqual([
      {
        action: "rename",
        project_name: "After",
        actor_id: owner,
        old_value: "Before",
        new_value: "After",
      },
      {
        action: "rename",
        project_name: "x".repeat(200),
        actor_id: admin,
        old_value: "After",
        new_value: "x".repeat(200),
      },
    ]);
  });

  it("keeps the new title through archive and restore, and delete confirms by it", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Old name");
    expect((await rename(owner, project, { title: "New name" })).status).toBe(200);
    expect((await archive(owner, project)).status).toBe(200);
    expect((await restore(owner, project)).status).toBe(200);
    expect((await row(project)).title).toBe("New name");
    expect((await archive(owner, project)).status).toBe(200);
    const del = (confirmName: string) =>
      api.request("DELETE", `/v1/projects/${project}`, {
        login: api.login(owner),
        body: { confirmName },
      });
    expect((await del("Old name")).status).toBe(400);
    expect((await del("New name")).status).toBe(200);
  });

  it("is idempotent for the same title and allows duplicate titles", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Same");
    await newProject(owner, "Twin");
    expect((await rename(owner, project, { title: " Same " })).status).toBe(200);
    expect(await events(project)).toEqual([]);
    expect((await rename(owner, project, { title: "Twin" })).status).toBe(200);
    expect((await row(project)).title).toBe("Twin");
  });

  it("rejects bad titles with 400 and changes nothing", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Keep");
    for (const body of [
      {},
      { title: 5 },
      { title: "" },
      { title: "   " },
      { title: "x".repeat(201) },
      null,
    ]) {
      expect((await rename(owner, project, body)).status).toBe(400);
    }
    expect((await row(project)).title).toBe("Keep");
    expect(await events(project)).toEqual([]);
  });

  it("answers 404 to strangers and unknown projects, 403 to editor and viewer, 409 when archived", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Guarded");
    const stranger = await newUser();
    expect((await rename(stranger, project, { title: "Nope" })).status).toBe(404);
    expect((await rename(owner, newId(), { title: "Nope" })).status).toBe(404);
    for (const role of ["editor", "viewer"]) {
      const user = await member(project, role);
      expect((await rename(user, project, { title: "Nope" })).status).toBe(403);
    }
    const removed = await member(project, "admin");
    await w.owner.query("UPDATE project_members SET removed_at=now() WHERE user_id=$1", [removed]);
    expect((await rename(removed, project, { title: "Nope" })).status).toBe(404);
    expect((await row(project)).title).toBe("Guarded");

    await archive(owner, project);
    const archived = await rename(owner, project, { title: "Nope" });
    expect(archived.status).toBe(409);
    expect((await row(project)).title).toBe("Guarded");
    expect((await events(project)).map((e) => e.action)).toEqual(["archive"]);
  });

  it("shows the new title in the project and device project lists", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Old title");
    await rename(owner, project, { title: "Shiny new title" });
    const device = await api.request("GET", "/v1/device/projects", { login: api.login(owner) });
    expect(device.status).toBe(200);
    expect(
      (device.json as { projects: { id: string; title: string }[] }).projects.find(
        (p) => p.id === project,
      ),
    ).toMatchObject({ title: "Shiny new title" });
    const listed = await new AccessService(w.runtimePool).listProjects({
      kind: "human",
      id: owner,
    });
    expect(listed.find((p) => p.id === project)?.title).toBe("Shiny new title");
  });

  it("serializes with a concurrent archive: no rename lands on an archived project", async () => {
    for (let i = 0; i < 5; i++) {
      const owner = await newUser();
      const project = await newProject(owner, "Race");
      const [r, a] = await Promise.all([
        rename(owner, project, { title: "Raced" }),
        archive(owner, project),
      ]);
      expect(a.status).toBe(200);
      expect([200, 409]).toContain(r.status);
      expect((await row(project)).title).toBe(r.status === 200 ? "Raced" : "Race");
      const actions = (await events(project)).map((e) => e.action);
      expect(actions).toEqual(r.status === 200 ? ["rename", "archive"] : ["archive"]);
    }
  });
});

describe("visibility", () => {
  it("lets only the owner switch, both ways, and logs it", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Switch");
    const res = await setVis(owner, project, { visibility: "public" });
    expect(res.status).toBe(200);
    expect(res.json).toEqual({ visibility: "public" });
    expect((await row(project)).visibility).toBe("public");
    expect((await setVis(owner, project, { visibility: "private" })).status).toBe(200);
    expect((await row(project)).visibility).toBe("private");
    expect(await events(project)).toEqual([
      {
        action: "visibility",
        project_name: "Switch",
        actor_id: owner,
        old_value: "private",
        new_value: "public",
      },
      {
        action: "visibility",
        project_name: "Switch",
        actor_id: owner,
        old_value: "public",
        new_value: "private",
      },
    ]);
  });

  it("is idempotent and rejects bad values", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Idem", "public");
    expect((await setVis(owner, project, { visibility: "public" })).status).toBe(200);
    expect(await events(project)).toEqual([]);
    for (const body of [{}, { visibility: "internal" }, { visibility: 1 }, null]) {
      expect((await setVis(owner, project, body)).status).toBe(400);
    }
    expect((await row(project)).visibility).toBe("public");
  });

  it("answers 404 to strangers, 403 to admin, editor and viewer, 409 when archived", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Owner only");
    expect((await setVis(await newUser(), project, { visibility: "public" })).status).toBe(404);
    expect((await setVis(owner, newId(), { visibility: "public" })).status).toBe(404);
    for (const role of ["admin", "editor", "viewer"]) {
      const user = await member(project, role);
      expect((await setVis(user, project, { visibility: "public" })).status).toBe(403);
    }
    expect((await row(project)).visibility).toBe("private");
    await archive(owner, project);
    expect((await setVis(owner, project, { visibility: "public" })).status).toBe(409);
    expect(await row(project)).toMatchObject({
      visibility: "private",
      archived_visibility: "private",
    });
  });

  it("keeps archive and restore correct around a switch", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Cycle");
    await setVis(owner, project, { visibility: "public" });
    await archive(owner, project);
    expect(await row(project)).toMatchObject({
      visibility: "private",
      archived_visibility: "public",
    });
    await restore(owner, project);
    expect(await row(project)).toMatchObject({ visibility: "public", archived_visibility: null });
  });

  it("going public exposes only nodes already marked public to anonymous readers", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Gate");
    const access = new AccessService(w.runtimePool);
    const service = new ContributionService(w.runtimePool, access);
    const reader = new GraphReader(w.runtimePool, access);
    const client = newId(),
      grant = newId();
    await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [client, owner]);
    await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
      grant,
      client,
      project,
      owner,
      ["graph:read", "graph:contribute", "graph:context"],
    ]);
    const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
    const human = await access.authenticate("Bearer " + pat.token);
    const url = [{ kind: "url" as const, ref: "https://example.org/settings" }];
    const r = await service.submitContribution(human, project, {
      contributionId: newId(),
      nodes: [
        { ref: "a", type: "decision", title: "Marked note", body: "marked", provenance: url },
        { ref: "b", type: "decision", title: "Hidden note", body: "hidden", provenance: url },
      ],
    });
    expect(r.status).toBe("applied");
    const [marked, hidden] = r.nodeIds as [string, string];
    const publish = await api.request("PUT", `/v1/projects/${project}/nodes/${marked}/visibility`, {
      login: api.login(owner),
      body: { public: true },
    });
    expect(publish.status).toBe(200);
    const anon = { kind: "anonymous" } as const;
    const read = async () =>
      (
        await reader.queryGraph(anon, project, { layers: ["research", "planning"], limit: 50 })
      ).nodes.map((n) => n.id);
    await expect(reader.queryGraph(anon, project, { limit: 5 })).rejects.toMatchObject({
      status: 404,
    });
    const marks = async () =>
      (
        await w.owner.query<{ node_id: string }>(
          "SELECT node_id FROM graph_node_public WHERE project_id=$1",
          [project],
        )
      ).rows;
    expect(await marks()).toEqual([{ node_id: marked }]);

    expect((await setVis(owner, project, { visibility: "public" })).status).toBe(200);
    expect(await marks()).toEqual([{ node_id: marked }]);
    const ids = await read();
    expect(ids).toContain(marked);
    expect(ids).not.toContain(hidden);
    // Switching back and forth leaves the marks alone.
    await setVis(owner, project, { visibility: "private" });
    await setVis(owner, project, { visibility: "public" });
    expect(await marks()).toEqual([{ node_id: marked }]);
  });
});

describe("display name", () => {
  it("changes the caller's own name, trimmed, and shows it in the session and members list", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Names");
    const editor = await member(project, "editor");
    const res = await setName(editor, { display_name: "  Ada Lovelace  " });
    expect(res.status).toBe(200);
    expect(res.json).toEqual({ display_name: "Ada Lovelace" });
    expect(
      (await w.owner.query("SELECT display_name FROM users WHERE id=$1", [editor])).rows[0],
    ).toEqual({ display_name: "Ada Lovelace" });
    const session = await authedApi.request("GET", "/v1/session", {
      login: authedApi.login(editor),
    });
    expect(session.json).toMatchObject({ display_name: "Ada Lovelace" });
    // Another user's name is untouched.
    expect(
      (await w.owner.query("SELECT display_name FROM users WHERE id=$1", [owner])).rows[0],
    ).toEqual({ display_name: null });
    const members = await authedApi.request("GET", `/v1/projects/${project}/members`, {
      login: authedApi.login(owner),
    });
    const list = (members.json as { members: { user_id: string; display_name: string | null }[] })
      .members;
    expect(list.find((m) => m.user_id === editor)?.display_name).toBe("Ada Lovelace");
    expect(list.find((m) => m.user_id === owner)?.display_name).toBeNull();
  });

  it("rejects bad names and unknown users", async () => {
    const user = await newUser();
    for (const body of [
      {},
      { display_name: 1 },
      { display_name: "  " },
      { display_name: "x".repeat(201) },
      null,
    ]) {
      expect((await setName(user, body)).status).toBe(400);
    }
    expect((await setName(user, { display_name: "x".repeat(200) })).status).toBe(200);
    expect((await setName(newId(), { display_name: "Ghost" })).status).toBe(403);
  });
});

describe("human session only", () => {
  it("refuses no session, a missing CSRF token and bearer tokens on every settings route", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Sealed");
    const client = newId(),
      grant = newId();
    await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [client, owner]);
    await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
      grant,
      client,
      project,
      owner,
      ["graph:read", "graph:contribute", "graph:context"],
    ]);
    const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
    const routes: [string, unknown][] = [
      [`/v1/projects/${project}/rename`, { title: "Hacked" }],
      [`/v1/projects/${project}/visibility`, { visibility: "public" }],
      ["/v1/account/display-name", { display_name: "Hacked" }],
    ];
    for (const [path, body] of routes) {
      expect((await api.request("POST", path, { body })).status).toBe(401);
      const noCsrf = await api.request("POST", path, {
        login: api.login(owner),
        body,
        headers: { "x-cboard-csrf": undefined },
      });
      expect(noCsrf.status).toBe(403);
      const bearer = await api.request("POST", path, {
        body,
        headers: { authorization: `Bearer ${pat.token}` },
      });
      expect(bearer.status).toBe(401);
    }
    expect(await row(project)).toMatchObject({ title: "Sealed", visibility: "private" });
    expect(
      (await w.owner.query("SELECT display_name FROM users WHERE id=$1", [owner])).rows[0],
    ).toEqual({
      display_name: null,
    });
  });

  it("does not let the runtime role write the tables or call the internals", async () => {
    await expect(
      w.runtimePool.query("SELECT cboard_settings_project($1,$2,true)", [newId(), newId()]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(w.runtimePool.query("UPDATE projects SET title='x'")).rejects.toMatchObject({
      code: "42501",
    });
    await expect(w.runtimePool.query("UPDATE users SET display_name='x'")).rejects.toMatchObject({
      code: "42501",
    });
  });
});
