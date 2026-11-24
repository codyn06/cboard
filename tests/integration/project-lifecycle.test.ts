/* eslint-disable @typescript-eslint/no-non-null-assertion -- IDs come from successful fixture writes. */
import { createHash } from "node:crypto";
import { AccessService, issueAccessToken } from "@cboard/access";
import { newId, type Uuid } from "@cboard/contracts";
import { ContributionService } from "@cboard/graph";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type RunningApi } from "./api-helpers.js";
import { World } from "./harness.js";

// #92: the owner archives, restores and deletes a project through session-only API routes,
// backed by the SECURITY DEFINER functions in migration 013.
let w: World;
let api: RunningApi;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w);
});
afterAll(async () => {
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
  title = "Lifecycle",
  visibility: "private" | "public" = "private",
): Promise<string> {
  const res = await api.request("POST", "/v1/projects", {
    login: api.login(owner),
    body: { title, visibility },
  });
  expect(res.status).toBe(201);
  return (res.json as { id: string }).id;
}

const archive = (user: Uuid, project: string) =>
  api.request("POST", `/v1/projects/${project}/archive`, { login: api.login(user) });
const restore = (user: Uuid, project: string) =>
  api.request("POST", `/v1/projects/${project}/restore`, { login: api.login(user) });
const remove = (user: Uuid, project: string, body: unknown) =>
  api.request("DELETE", `/v1/projects/${project}`, { login: api.login(user), body });

const row = async (project: string) =>
  (
    await w.owner.query<{ visibility: string; archived_at: Date | null }>(
      "SELECT visibility, archived_at FROM projects WHERE id=$1",
      [project],
    )
  ).rows[0];
const events = async (project: string) =>
  (
    await w.owner.query<{ action: string; project_name: string; actor_id: string }>(
      "SELECT action, project_name, actor_id FROM project_lifecycle_events WHERE project_id=$1 ORDER BY at, id",
      [project],
    )
  ).rows;

describe("archive and restore", () => {
  it("archives, hides a public project and restores its visibility", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Public one", "public");
    const stranger = await newUser();
    const visibleTo = async (user: Uuid) =>
      (await new AccessService(w.db.pool).listProjects({ kind: "human", id: user })).map(
        (p) => p.id,
      );
    expect(await visibleTo(stranger)).toContain(project);

    expect((await archive(owner, project)).status).toBe(200);
    expect(await row(project)).toMatchObject({ visibility: "private" });
    expect((await row(project))!.archived_at).not.toBeNull();
    expect(await visibleTo(stranger)).not.toContain(project);
    expect((await archive(owner, project)).status).toBe(409);

    expect((await restore(owner, project)).status).toBe(200);
    expect(await row(project)).toMatchObject({ visibility: "public", archived_at: null });
    expect(await visibleTo(stranger)).toContain(project);
    expect((await restore(owner, project)).status).toBe(409);

    expect((await events(project)).map((e) => e.action)).toEqual(["archive", "restore"]);
  });

  it("keeps a private project private through the cycle", async () => {
    const owner = await newUser();
    const project = await newProject(owner);
    await archive(owner, project);
    await restore(owner, project);
    expect(await row(project)).toMatchObject({ visibility: "private", archived_at: null });
  });
});

describe("who may call", () => {
  it("refuses non-owner members, strangers and unknown projects (403)", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Guarded");
    const roles = ["admin", "editor", "viewer"] as const;
    const people = [await newUser(), await newUser(), await newUser(), await newUser()];
    for (const [i, role] of roles.entries()) {
      await w.owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [
        project,
        people[i],
        role,
      ]);
    }
    for (const user of people) {
      expect((await archive(user, project)).status).toBe(403);
      expect((await restore(user, project)).status).toBe(403);
      expect((await remove(user, project, { confirmName: "Guarded" })).status).toBe(403);
    }
    expect((await archive(owner, newId())).status).toBe(403);
    expect(await events(project)).toEqual([]);
    expect((await row(project))!.archived_at).toBeNull();
  });

  it("refuses a removed owner", async () => {
    const owner = await newUser();
    const project = await newProject(owner);
    await w.owner.query("UPDATE project_members SET removed_at=now() WHERE project_id=$1", [
      project,
    ]);
    expect((await archive(owner, project)).status).toBe(403);
  });

  it("needs a session and the CSRF token; a bearer token does not count", async () => {
    const owner = await newUser();
    const project = await newProject(owner);
    expect((await api.request("POST", `/v1/projects/${project}/archive`)).status).toBe(401);
    const noCsrf = await api.request("POST", `/v1/projects/${project}/archive`, {
      login: api.login(owner),
      headers: { "x-cboard-csrf": undefined },
    });
    expect(noCsrf.status).toBe(403);
    const noCsrfDelete = await api.request("DELETE", `/v1/projects/${project}`, {
      login: api.login(owner),
      body: { confirmName: "x" },
      headers: { "x-cboard-csrf": undefined },
    });
    expect(noCsrfDelete.status).toBe(403);

    const client = newId(),
      grant = newId();
    await w.owner.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [client, owner]);
    await w.owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
      grant,
      client,
      project,
      owner,
      ["graph:read"],
    ]);
    const pat = await issueAccessToken(w.owner, grant, new Date(Date.now() + 3600000));
    const bearer = await api.request("POST", `/v1/projects/${project}/archive`, {
      headers: { authorization: `Bearer ${pat.token}` },
    });
    expect(bearer.status).toBe(401);
    expect((await row(project))!.archived_at).toBeNull();
  });

  it("does not let the runtime role call the internals or write the tables", async () => {
    await expect(
      w.runtimePool.query("SELECT cboard_lifecycle_project($1,$2)", [newId(), newId()]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.runtimePool.query(
        "INSERT INTO project_lifecycle_events(project_id,project_name,action,actor_id) VALUES($1,'x','delete',$1)",
        [newId()],
      ),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      w.runtimePool.query("UPDATE projects SET archived_at=now()"),
    ).rejects.toMatchObject({ code: "42501" });
  });

  it("does not let the setting open the guards to the runtime role", async () => {
    const client = await w.runtimePool.connect();
    try {
      await client.query("BEGIN");
      await client.query("SELECT set_config('cboard.project_delete', $1, true)", [newId()]);
      await expect(client.query("DELETE FROM graph_nodes")).rejects.toMatchObject({
        code: "42501",
      });
    } finally {
      await client.query("ROLLBACK");
      client.release();
    }
  });
});

describe("delete", () => {
  it("refuses an active project, a wrong name and a bad body", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Exact Name");
    expect((await remove(owner, project, { confirmName: "Exact Name" })).status).toBe(409);
    await archive(owner, project);
    for (const body of [{ confirmName: "exact name" }, { confirmName: "Exact Name " }]) {
      expect((await remove(owner, project, body)).status).toBe(400);
    }
    for (const body of [{}, { confirmName: 5 }, { confirmName: "" }, null]) {
      expect((await remove(owner, project, body)).status).toBe(400);
    }
    expect((await row(project)) !== undefined).toBe(true);
    expect((await events(project)).map((e) => e.action)).toEqual(["archive"]);
  });

  it("deletes an archived project and keeps one lifecycle record outside its data", async () => {
    const owner = await newUser();
    const project = await newProject(owner, "Doomed");
    await archive(owner, project);
    const res = await remove(owner, project, { confirmName: "Doomed" });
    expect(res.status).toBe(200);
    expect(await row(project)).toBeUndefined();
    expect(await events(project)).toEqual([
      { action: "archive", project_name: "Doomed", actor_id: owner },
      { action: "delete", project_name: "Doomed", actor_id: owner },
    ]);
    // Gone for good: it cannot be archived, restored or deleted again.
    expect((await archive(owner, project)).status).toBe(403);
    expect((await remove(owner, project, { confirmName: "Doomed" })).status).toBe(403);
  });

  it("does not answer other methods on other routes", async () => {
    const owner = await newUser();
    expect(
      (await api.request("DELETE", "/v1/projects", { login: api.login(owner), body: {} })).status,
    ).toBe(405);
    expect(
      (
        await api.request("DELETE", `/v1/projects/${newId()}/archive`, {
          login: api.login(owner),
          body: {},
        })
      ).status,
    ).toBe(405);
  });
});

// --- Catalog-driven completeness -------------------------------------------------------------

const source = [{ kind: "url" as const, ref: "https://example.org/lifecycle" }];

/** One project with a row in every project-scoped table (see `discover`). */
async function seed(owner: Uuid, title: string): Promise<string> {
  const project = await newProject(owner, title);
  const o = w.owner;
  const editor = await newUser();
  await o.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, editor]);
  const agent = newId(),
    grant = newId();
  await o.query("INSERT INTO agent_clients VALUES($1,$2,'agent')", [agent, owner]);
  await o.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,$5,NULL)", [
    grant,
    agent,
    project,
    owner,
    ["graph:read", "graph:contribute", "graph:context", "board:read", "board:write"],
  ]);
  const pat = await issueAccessToken(o, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(w.db.pool);
  const principal = await access.authenticate(`Bearer ${pat.token}`);
  const service = new ContributionService(w.db.pool, access);
  const first = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      { ref: "a", type: "decision", title: "D", body: "b", provenance: source, clientKey: "d:1" },
      { ref: "b", type: "task", title: "T", body: "", provenance: source },
    ],
    edges: [{ type: "implements", from: "b", to: "a", provenance: source }],
  });
  expect(first.status).toBe("applied");
  const revised = await service.submitContribution(principal, project, {
    contributionId: newId(),
    revisions: [
      { nodeId: first.nodeIds[0]!, expectedRevision: 1, title: "D2", provenance: source },
    ],
  });
  expect(revised.status).toBe("applied");

  const boards = await o.query<{ id: string; surface: string }>(
    "SELECT id, surface FROM whiteboards WHERE project_id=$1",
    [project],
  );
  const human = boards.rows.find((b) => b.surface === "human")!.id;
  await o.query(
    `INSERT INTO whiteboard_elements(board_id, element_id, version, version_nonce, data, author_kind,
       author_id, last_editor_kind, last_editor_id, seq)
     VALUES ($1,'e1',1,7,'{"type":"rectangle"}','human',$2,'human',$2,0)`,
    [human, owner],
  );
  await o.query("UPDATE whiteboard_elements SET version=2 WHERE board_id=$1", [human]);
  const png = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
    "base64",
  );
  await o.query(
    `INSERT INTO whiteboard_files(board_id, sha256, mime, byte_size, data, created_by, author_kind)
     VALUES ($1,$2,'image/png',$3,$4,$5,'human')`,
    [human, createHash("sha256").update(png).digest("hex"), png.length, png, owner],
  );
  await o.query(
    `INSERT INTO project_invitations(id, project_id, email, role, invited_by, expires_at)
     VALUES ($1,$2,$3,'viewer',$4, now() + interval '1 day')`,
    [newId(), project, `${newId()}@example.org`, owner],
  );
  await o.query(
    `INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title)
     VALUES ($1,$2,'human','human',$3,'note','journal entry')`,
    [newId(), project, owner],
  );
  await o.query(
    "INSERT INTO graph_node_public(project_id, node_id, set_by_kind, set_by, graph_revision) VALUES($1,$2,'human',$3,0)",
    [project, newId(), owner],
  );
  // Code history compaction records (migration 017) go with the project through their foreign keys.
  await o.query(
    "INSERT INTO graph_code_retention(project_id, boundary_revision, actor_id) VALUES($1,1,$2)",
    [project, owner],
  );
  await o.query(
    `INSERT INTO graph_code_compactions(project_id, actor_id, rule_version, dry_run, counts, boundary_revision)
     VALUES($1,$2,1,false,'{}',1)`,
    [project, owner],
  );
  // An OAuth connection (migration 023) hangs off the agent grant and goes with it.
  await o.query(
    "INSERT INTO oauth_grants(id, user_id, client_id, client_name, agent_grant_id) VALUES($1,$2,'client-1','Agent',$3)",
    [newId(), owner, grant],
  );
  const tokenId = (
    await o.query<{ id: string }>("SELECT id FROM access_tokens WHERE grant_id=$1", [grant])
  ).rows[0]!.id;
  await o.query(
    `INSERT INTO device_grants(id, device_code_hash, user_code, status, client_public_key,
       interval_seconds, expires_at, approver_id, project_id, scopes, lifetime_days, token_id)
     VALUES ($1,$2,$3,'approved','k',5, now() + interval '1 hour',$4,$5,'{graph:read}',7,$6)`,
    [
      newId(),
      createHash("sha256").update(newId()).digest("hex"),
      "ABCDEFGH"
        .split("")
        .sort(() => Math.random() - 0.5)
        .join(""),
      owner,
      project,
      tokenId,
    ],
  );
  return project;
}

/**
 * Every table holding project data: a project_id column, a board_id column (boards belong to a
 * project), or a foreign key chain to projects. Found from the catalog, so a table added later
 * is covered without editing this list; the seed above must then fill it or the test fails.
 */
async function discover(): Promise<string[]> {
  const direct = await w.owner.query<{ t: string }>(
    `SELECT DISTINCT table_name AS t FROM information_schema.columns
      WHERE table_schema='public' AND column_name IN ('project_id','board_id')`,
  );
  const reach = new Set<string>(["projects", ...direct.rows.map((r) => r.t)]);
  const fks = await w.owner.query<{ child: string; parent: string }>(
    `SELECT c.conrelid::regclass::text AS child, c.confrelid::regclass::text AS parent
       FROM pg_constraint c WHERE c.contype='f' AND c.connamespace='public'::regnamespace`,
  );
  for (let grew = true; grew;) {
    grew = false;
    for (const { child, parent } of fks.rows) {
      if (reach.has(parent) && !reach.has(child)) {
        reach.add(child);
        grew = true;
      }
    }
  }
  reach.delete("project_lifecycle_events");
  // Phase 0 tables belong to workspaces (001), not projects.
  const legacy = await w.owner.query<{ t: string }>(
    `SELECT DISTINCT table_name AS t FROM information_schema.columns
      WHERE table_schema='public' AND column_name='workspace_id'`,
  );
  for (const { t } of legacy.rows) reach.delete(t);
  return [...reach].sort();
}

async function counts(tables: string[]): Promise<Record<string, number>> {
  const out: Record<string, number> = {};
  for (const t of tables) {
    const { rows } = await w.owner.query<{ n: string }>(`SELECT count(*) AS n FROM ${t}`);
    out[t] = Number(rows[0]!.n);
  }
  return out;
}

describe("completeness", () => {
  it("deletes a project's rows from every table and leaves another project intact", async () => {
    // Fresh database state per table would be ideal; counts are compared as differences instead.
    const tables = await discover();
    expect(tables).toEqual(
      expect.arrayContaining([
        "projects",
        "project_members",
        "whiteboards",
        "whiteboard_elements",
        "whiteboard_files",
        "whiteboard_element_log",
        "whiteboard_seq",
        "graph_nodes",
        "graph_edges",
        "graph_node_heads",
        "graph_edge_heads",
        "graph_contributions",
        "graph_sequences",
        "graph_identities",
        "graph_node_provenance",
        "graph_edge_provenance",
        "agent_grants",
        "access_tokens",
        "device_grants",
        "oauth_grants",
        "project_invitations",
      ]),
    );
    const owner = await newUser();
    const base = await counts(tables);
    const a = await seed(owner, "Doomed A");
    const afterA = await counts(tables);
    const b = await seed(owner, "Survivor B");
    const afterB = await counts(tables);

    // The seed filled every discovered table with at least one row for each project.
    const empty = tables.filter((t) => afterA[t]! - base[t]! < 1);
    expect(empty).toEqual([]);

    await archive(owner, a);
    expect((await remove(owner, a, { confirmName: "Doomed A" })).status).toBe(200);
    const after = await counts(tables);
    const leftover = tables.filter((t) => after[t]! !== afterB[t]! - (afterA[t]! - base[t]!));
    expect(leftover).toEqual([]);
    // Every row of the survivor is still there, and its client too.
    expect(await row(b)).toBeDefined();
    const clients = await w.owner.query(
      "SELECT count(*)::int AS n FROM agent_clients WHERE user_id=$1",
      [owner],
    );
    expect((clients.rows[0] as { n: number }).n).toBeGreaterThanOrEqual(1);
    // No row anywhere still names the deleted project.
    for (const t of tables) {
      const cols = await w.owner.query<{ column_name: string }>(
        `SELECT column_name FROM information_schema.columns
          WHERE table_schema='public' AND table_name=$1 AND column_name='project_id'`,
        [t],
      );
      if (cols.rows.length > 0) {
        const left = await w.owner.query(`SELECT 1 FROM ${t} WHERE project_id=$1`, [a]);
        expect(left.rows, t).toEqual([]);
      }
    }
    expect((await events(a)).map((e) => e.action)).toEqual(["archive", "delete"]);
  });

  it("leaves the append-only guards active for everyone else afterwards", async () => {
    const owner = await newUser();
    const project = await seed(owner, "Guard check");
    await archive(owner, project);
    await remove(owner, project, { confirmName: "Guard check" });
    await expect(w.owner.query("DELETE FROM graph_nodes")).rejects.toMatchObject({
      code: "23000",
    });
    await expect(w.owner.query("DELETE FROM project_lifecycle_events")).rejects.toMatchObject({
      code: "23000",
    });
  });
  it("refuses a non-definer role that sets the delete bypass itself", async () => {
    const owner = await newUser();
    const project = await seed(owner, "Bypass check");
    const role = `evil_${newId().replaceAll("-", "").slice(0, 12)}`;
    const adminUrl = process.env["CBOARD_PG_ADMIN_URL"];
    if (!adminUrl) throw new Error("CBOARD_PG_ADMIN_URL is not set");
    const admin = new pg.Pool({ connectionString: adminUrl, max: 1 });
    const ownerName = (await w.owner.query<{ u: string }>("SELECT current_user AS u")).rows[0]!.u;
    await admin.query(`CREATE ROLE ${role}`);
    await admin.query(`GRANT ${role} TO "${ownerName}"`);
    await w.owner.query(`GRANT SELECT, DELETE ON graph_nodes, project_lifecycle_events TO ${role}`);
    await archive(owner, project);
    const attempt = async (sql: string, setting: string) => {
      const c = await w.owner.connect();
      try {
        await c.query("BEGIN");
        await c.query(`SET LOCAL ROLE ${role}`);
        await c.query("SELECT set_config('cboard.project_delete', $1, true)", [setting]);
        await c.query(sql);
      } finally {
        await c.query("ROLLBACK");
        c.release();
      }
    };
    await expect(attempt("DELETE FROM graph_nodes", project)).rejects.toMatchObject({
      code: "23000",
    });
    await expect(attempt("DELETE FROM project_lifecycle_events", project)).rejects.toMatchObject({
      code: "23000",
    });
    expect((await events(project)).map((e) => e.action)).toEqual(["archive"]);
    const nodes = await w.owner.query("SELECT 1 FROM graph_nodes WHERE project_id=$1", [project]);
    expect(nodes.rows.length).toBeGreaterThan(0);
    // The real path still works and keeps the lifecycle events.
    expect((await remove(owner, project, { confirmName: "Bypass check" })).status).toBe(200);
    expect((await events(project)).map((e) => e.action)).toEqual(["archive", "delete"]);
    await w.owner.query(`REVOKE ALL ON graph_nodes, project_lifecycle_events FROM ${role}`);
    await admin.query(`DROP ROLE ${role}`);
    await admin.end();
  });
});
