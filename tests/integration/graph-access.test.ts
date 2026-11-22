import { randomBytes, randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import pg from "pg";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AccessService, issueAccessToken } from "../../packages/access/dist/index.js";

// Separate scratch database: intentionally apply only graph identity/access migrations.
// Global setup provides validated direct owner/runtime logins on the same server.
describe("graph access foundation", () => {
  let admin: pg.Pool, owner: pg.Pool, runtime: pg.Pool, service: AccessService;
  const database = `cboard_access_${randomBytes(8).toString("hex")}`;
  const project = randomUUID(),
    other = randomUUID(),
    user = randomUUID(),
    client = randomUUID(),
    grant = randomUUID();
  let token: string;
  beforeAll(async () => {
    const required = (name: string) => {
      const value = process.env[name];
      if (!value) throw new Error(`${name} required`);
      return value;
    };
    const url = (base: string) => {
      const u = new URL(base);
      u.pathname = `/${database}`;
      return u.toString();
    };
    admin = new pg.Pool({ connectionString: required("CBOARD_PG_ADMIN_URL"), max: 1 });
    await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
    await admin.query(`REVOKE ALL ON DATABASE ${database} FROM PUBLIC`);
    await admin.query(`GRANT CONNECT ON DATABASE ${database} TO cboard_runtime`);
    owner = new pg.Pool({ connectionString: url(required("CBOARD_PG_OWNER_URL")), max: 2 });
    runtime = new pg.Pool({ connectionString: url(required("CBOARD_PG_RUNTIME_URL")), max: 2 });
    for (const name of ["004_project_identity.sql", "005_agent_access.sql"]) {
      await owner.query(
        await readFile(
          new URL(`../../packages/postgres/migrations/${name}`, import.meta.url),
          "utf8",
        ),
      );
    }
    await owner.query(
      "INSERT INTO projects VALUES($1,'private title','private',$3),($2,'public title','public',$3)",
      [project, other, user],
    );
    await owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [project, user]);
    await owner.query("INSERT INTO agent_clients VALUES($1,$2,'test')", [client, user]);
    await owner.query(
      "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute'],NULL)",
      [grant, client, project, user],
    );
    token = (await issueAccessToken(owner, grant, new Date(Date.now() + 3600000))).token;
    service = new AccessService(runtime);
  });
  afterAll(async () => {
    await runtime.end();
    await owner.end();
    {
      // Wait for closed pool backends before dropping, as in the shared harness.
      const deadline = Date.now() + 10000;
      while (Date.now() < deadline) {
        if (
          (await admin.query("SELECT 1 FROM pg_stat_activity WHERE datname=$1", [database]))
            .rowCount === 0
        )
          break;
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
      await admin.query(`DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
      await admin.end();
    }
  });
  it("rejects malformed authorization even for public access", async () => {
    for (const value of [
      "",
      "Basic abc",
      "Bearer nope",
      "Bearer reviewer",
      "Bearer cbp_" + "a".repeat(43) + " extra",
    ]) {
      await expect(service.authenticate(value)).rejects.toMatchObject({ status: 401 });
    }
    expect(await service.authenticate(undefined)).toEqual({ kind: "anonymous" });
  });
  it("isolates public readers and never returns private titles", async () => {
    expect(await service.authorize({ kind: "anonymous" }, other, "graph.read")).toMatchObject({
      readContext: false,
    });
    await expect(
      service.authorize({ kind: "anonymous" }, project, "graph.read"),
    ).rejects.toMatchObject({ status: 404, message: "not_found" });
    expect((await service.listProjects({ kind: "anonymous" })).map((p) => p.id)).toEqual([other]);
  });
  it("allows human member context reads but denies human contribution", async () => {
    expect(
      await service.authorize({ kind: "human", id: user }, project, "graph.read"),
    ).toMatchObject({ readContext: true });
    await expect(
      service.authorize({ kind: "human", id: user }, project, "graph.contribute"),
    ).rejects.toMatchObject({ status: 403 });
  });
  it("checks delegated rights, fresh scopes, and project isolation", async () => {
    const agent = await service.authenticate(`Bearer ${token}`);
    expect(await service.authorize(agent, project, "graph.read")).toMatchObject({
      readContext: true,
    });
    // A token for another project reads a public project with the anonymous rights only (#193).
    expect(await service.authorize(agent, other, "graph.read")).toMatchObject({
      readContext: false,
    });
    await expect(service.authorize(agent, other, "graph.contribute")).rejects.toMatchObject({
      status: 403,
    });
    await owner.query("UPDATE agent_grants SET scopes=ARRAY['graph:context'] WHERE id=$1", [grant]);
    const tx = await runtime.connect();
    try {
      await tx.query("BEGIN");
      expect(await service.authorize(agent, project, "graph.contribute", tx)).toMatchObject({
        readContext: false,
      });
      expect(agent.kind === "agent" && agent.scopes).toEqual(["graph:context"]);
      await expect(service.authorize(agent, project, "graph.read", tx)).rejects.toMatchObject({
        status: 404,
      });
      await tx.query("ROLLBACK");
    } finally {
      tx.release();
    }
    await owner.query("UPDATE project_members SET role='viewer' WHERE project_id=$1", [project]);
    await expect(service.authorize(agent, project, "graph.contribute")).rejects.toMatchObject({
      status: 404,
    });
    await owner.query(
      "UPDATE project_members SET role='editor', removed_at=now() WHERE project_id=$1",
      [project],
    );
    await expect(service.authorize(agent, project, "graph.contribute")).rejects.toMatchObject({
      status: 401,
    });
    await owner.query("UPDATE project_members SET removed_at=NULL WHERE project_id=$1", [project]);
    await owner.query(
      "UPDATE agent_grants SET scopes=ARRAY['graph:read','graph:contribute'] WHERE id=$1",
      [grant],
    );
  });
  it("rejects grant revocation, token revocation and expiration on each request", async () => {
    const agent = await service.authenticate(`Bearer ${token}`);
    await owner.query("UPDATE agent_grants SET revoked_at=now() WHERE id=$1", [grant]);
    await expect(service.authorize(agent, project, "graph.read")).rejects.toMatchObject({
      status: 401,
    });
    await owner.query("UPDATE agent_grants SET revoked_at=NULL WHERE id=$1", [grant]);
    await owner.query("UPDATE access_tokens SET revoked_at=now() WHERE grant_id=$1", [grant]);
    await expect(service.authenticate(`Bearer ${token}`)).rejects.toMatchObject({ status: 401 });
    await expect(service.authorize(agent, project, "graph.read")).rejects.toMatchObject({
      status: 401,
    });
    await owner.query(
      "UPDATE access_tokens SET revoked_at=NULL,expires_at=now()-interval '1 second' WHERE grant_id=$1",
      [grant],
    );
    await expect(service.authorize(agent, project, "graph.read")).rejects.toMatchObject({
      status: 401,
    });
  });
  it("stores hashes only and grants runtime no credential mutation", async () => {
    const stored = (
      await owner.query<{ token_hash: string }>("SELECT token_hash FROM access_tokens")
    ).rows[0];
    expect(stored?.token_hash).toMatch(/^[0-9a-f]{64}$/);
    expect(stored?.token_hash).not.toBe(token);
    await expect(
      runtime.query("UPDATE agent_grants SET revoked_at=now() WHERE id=$1", [grant]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(
      owner.query("INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read'],NULL)", [
        randomUUID(),
        client,
        other,
        user,
      ]),
    ).rejects.toMatchObject({ code: "23503" });
  });
});
