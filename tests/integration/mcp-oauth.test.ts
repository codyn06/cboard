import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { AccessError, AccessService } from "@cboard/access";
import { createOAuthTokenVerifier } from "@cboard/api";
import { newId } from "@cboard/contracts";
import { createGraphHandler } from "@cboard/mcp";
import { SignJWT, createLocalJWKSet, exportJWK, generateKeyPair, type JWK } from "jose";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { createServer } from "../../apps/server/dist/index.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { CSRF_HEADER, seedProject, type Role } from "./board-helpers.js";
import { World } from "./harness.js";

// #34: an MCP client signs in through the Supabase OAuth server; cboard keeps the rights in an
// OAuth grant created at consent. Tokens here are signed with a local key (no network).
const ISSUER = "https://project.supabase.co/auth/v1";
const RESOURCE = "https://cboard.example.com/mcp";
const CLIENT = "c6c5a0f0-0000-4000-8000-000000000002";

let w: World;
let api: RunningApi;
let signingKey: CryptoKey;
let access: AccessService;
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w, { oauth: true });
  const pair = await generateKeyPair("ES256", { extractable: true });
  signingKey = pair.privateKey;
  const jwk: JWK = { ...(await exportJWK(pair.publicKey)), kid: "k1", alg: "ES256" };
  access = new AccessService(
    w.runtimePool,
    createOAuthTokenVerifier({
      issuer: ISSUER,
      audience: RESOURCE,
      jwks: createLocalJWKSet({ keys: [jwk] }),
    }),
  );
});
afterAll(async () => {
  await api.close();
  await w.close();
});

interface Person {
  id: string;
  subject: string;
}
/** A project whose members are real users with a Supabase identity. */
async function project(members: Record<string, Role>) {
  const f = await seedProject(w, "private", members);
  const people: Record<string, Person> = {};
  for (const [name, id] of Object.entries(f.users)) {
    const subject = `sub-${newId()}`;
    await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [
      id,
      `${name}-${id}@example.com`,
    ]);
    await w.owner.query(
      "INSERT INTO auth_identities(provider,subject,user_id) VALUES('supabase',$1,$2)",
      [subject, id],
    );
    people[name] = { id, subject };
  }
  return { ...f, people };
}

async function jwt(subject: string, o: { client?: string; aud?: string; exp?: number } = {}) {
  return new SignJWT({ sub: subject, client_id: o.client ?? CLIENT, role: "authenticated" })
    .setProtectedHeader({ alg: "ES256", kid: "k1" })
    .setIssuer(ISSUER)
    .setAudience(o.aud ?? RESOURCE)
    .setIssuedAt()
    .setExpirationTime(o.exp ?? Math.floor(Date.now() / 1000) + 3600)
    .sign(signingKey);
}

const consent = (user: string, body: Record<string, unknown>) =>
  api.request("POST", "/v1/oauth/grants", { login: api.login(user as never), body });
const grantBody = (projectId: string, scopes: string[], extra: Record<string, unknown> = {}) => ({
  client_id: CLIENT,
  client_name: "Test Agent",
  project_id: projectId,
  scopes,
  ...extra,
});
const bearer = (token: string) => `Bearer ${token}`;
const status = async (authorization: string) => {
  try {
    await access.authenticate(authorization);
    return 200;
  } catch (error) {
    if (error instanceof AccessError) return error.status;
    throw error;
  }
};

describe("OAuth grants and the /mcp token check", () => {
  it("a consent lets the client in with exactly the granted project and scopes", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const res = await consent(owner.id, grantBody(f.projectId, ["graph:read", "graph:contribute"]));
    expect(res.status).toBe(201);
    expect(res.headers.get("cache-control")).toBe("no-store");

    const principal = await access.authenticate(bearer(await jwt(owner.subject)));
    expect(principal).toMatchObject({ kind: "agent", userId: owner.id });
    await expect(access.authorize(principal, f.projectId, "graph.read")).resolves.toBeTruthy();
    await expect(
      access.authorize(principal, f.projectId, "graph.contribute"),
    ).resolves.toBeTruthy();
    // graph:context and the board scopes were not granted.
    await expect(access.authorize(principal, f.projectId, "board.read")).rejects.toMatchObject({
      status: 404,
    });
    expect(await access.whoami(principal)).toMatchObject({
      project: { id: f.projectId },
      scopes: ["graph:read", "graph:contribute"],
      role: "owner",
      readOnly: false,
    });
    // Another project of the same user carries no rights.
    const other = await project({ owner: "owner" });
    await expect(access.authorize(principal, other.projectId, "graph.read")).rejects.toMatchObject({
      status: 404,
    });
  });

  it("board scopes can be granted and open the boards as for a personal token (#248)", async () => {
    const f = await project({ owner: "owner", viewer: "viewer" });
    const owner = f.people["owner"] as Person;
    const viewer = f.people["viewer"] as Person;

    // board:read reads boards of both surfaces but writes none.
    expect(
      (await consent(owner.id, grantBody(f.projectId, ["graph:read", "board:read"]))).status,
    ).toBe(201);
    const reader = await access.authenticate(bearer(await jwt(owner.subject)));
    for (const surface of ["human", "ai"] as const) {
      await expect(
        access.authorize(reader, f.projectId, "board.read", undefined, surface),
      ).resolves.toBeTruthy();
    }
    await expect(
      access.authorize(reader, f.projectId, "board.write", undefined, "ai"),
    ).rejects.toMatchObject({ status: 403 });
    const listed = (
      await api.request("GET", "/v1/oauth/grants", { login: api.login(owner.id as never) })
    ).json as { grants: { scopes: string[] }[] };
    expect(listed.grants[0]?.scopes).toEqual(["graph:read", "board:read"]);

    // board:write edits the AI board only, never the human one.
    expect(
      (await consent(owner.id, grantBody(f.projectId, ["graph:read", "board:read", "board:write"])))
        .status,
    ).toBe(201);
    const writer = await access.authenticate(bearer(await jwt(owner.subject)));
    await expect(
      access.authorize(writer, f.projectId, "board.write", undefined, "ai"),
    ).resolves.toBeTruthy();
    await expect(
      access.authorize(writer, f.projectId, "board.write", undefined, "human"),
    ).rejects.toMatchObject({ status: 403 });

    // Without the scope the boards stay hidden.
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    const none = await access.authenticate(bearer(await jwt(owner.subject)));
    await expect(
      access.authorize(none, f.projectId, "board.read", undefined, "ai"),
    ).rejects.toMatchObject({ status: 404 });

    // A viewer may ask for board:read but never board:write.
    expect((await consent(viewer.id, grantBody(f.projectId, ["board:read"]))).status).toBe(201);
    expect(
      (await consent(viewer.id, grantBody(f.projectId, ["board:read", "board:write"]))).status,
    ).toBe(403);

    // Revoking the grant ends board access on the next request.
    await consent(owner.id, grantBody(f.projectId, ["graph:read", "board:write"]));
    const token = bearer(await jwt(owner.subject));
    const grants = (
      await api.request("GET", "/v1/oauth/grants", { login: api.login(owner.id as never) })
    ).json as { grants: { id: string }[] };
    await api.request("POST", `/v1/oauth/grants/${grants.grants[0]?.id ?? ""}/revoke`, {
      login: api.login(owner.id as never),
    });
    expect(await status(token)).toBe(401);
  });

  it("is refused without a grant, for another client, another user or an unknown user", async () => {
    const f = await project({ owner: "owner", editor: "editor" });
    const owner = f.people["owner"] as Person;
    const editor = f.people["editor"] as Person;
    expect(await status(bearer(await jwt(owner.subject)))).toBe(401); // no grant yet
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    expect(await status(bearer(await jwt(owner.subject)))).toBe(200);
    expect(await status(bearer(await jwt(owner.subject, { client: "other-client" })))).toBe(401);
    expect(await status(bearer(await jwt(editor.subject)))).toBe(401);
    expect(await status(bearer(await jwt(`sub-${newId()}`)))).toBe(401);
  });

  it("refuses tokens with the default audience, another audience or that expired", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    expect(await status(bearer(await jwt(owner.subject, { aud: "authenticated" })))).toBe(401);
    expect(
      await status(bearer(await jwt(owner.subject, { aud: "https://x.example.com/mcp" }))),
    ).toBe(401);
    expect(
      await status(bearer(await jwt(owner.subject, { exp: Math.floor(Date.now() / 1000) - 600 }))),
    ).toBe(401);
    // Change the first signature character: the last one carries unused padding bits, so
    // swapping it can leave the decoded signature (and the token) valid.
    const [head = "", body = "", sig = ""] = (await jwt(owner.subject)).split(".");
    const forged = `${head}.${body}.${sig[0] === "A" ? "B" : "A"}${sig.slice(1)}`;
    expect(await status(bearer(forged))).toBe(401);
  });

  it("stops on the next request after revocation, and the list shows it", async () => {
    const f = await project({ owner: "owner", editor: "editor" });
    const owner = f.people["owner"] as Person;
    const editor = f.people["editor"] as Person;
    const created = (await consent(owner.id, grantBody(f.projectId, ["graph:read"]))).json as {
      id: string;
    };
    const token = bearer(await jwt(owner.subject));
    expect(await status(token)).toBe(200);
    const login = api.login(owner.id as never);
    // Another user can neither see nor revoke it.
    const steal = await api.request("POST", `/v1/oauth/grants/${created.id}/revoke`, {
      login: api.login(editor.id as never),
    });
    expect(steal.status).toBe(404);
    expect(await status(token)).toBe(200);
    const mine = await api.request("GET", "/v1/oauth/grants", { login });
    expect((mine.json as { grants: unknown[] }).grants).toEqual([
      expect.objectContaining({
        id: created.id,
        client_id: CLIENT,
        client_name: "Test Agent",
        project_id: f.projectId,
        scopes: ["graph:read"],
        status: "active",
      }),
    ]);
    expect(
      (
        (await api.request("GET", "/v1/oauth/grants", { login: api.login(editor.id as never) }))
          .json as { grants: unknown[] }
      ).grants,
    ).toEqual([]);

    const revoke = await api.request("POST", `/v1/oauth/grants/${created.id}/revoke`, { login });
    expect(revoke.status).toBe(200);
    expect(await status(token)).toBe(401);
    expect(
      (
        (await api.request("GET", "/v1/oauth/grants", { login })).json as {
          grants: { status: string }[];
        }
      ).grants[0]?.status,
    ).toBe("revoked");
    expect(
      (await api.request("POST", `/v1/oauth/grants/${created.id}/revoke`, { login })).status,
    ).toBe(404);
  });

  it("effective rights are the smaller of the grant and the live membership", async () => {
    const f = await project({ owner: "owner", editor: "editor", viewer: "viewer" });
    const editor = f.people["editor"] as Person;
    const viewer = f.people["viewer"] as Person;
    // A viewer cannot be granted write scopes at consent.
    expect(
      (await consent(viewer.id, grantBody(f.projectId, ["graph:read", "graph:contribute"]))).status,
    ).toBe(403);
    // An editor with a read-only grant cannot contribute.
    await consent(editor.id, grantBody(f.projectId, ["graph:read"]));
    const readOnly = await access.authenticate(bearer(await jwt(editor.subject)));
    await expect(access.authorize(readOnly, f.projectId, "graph.contribute")).rejects.toMatchObject(
      {
        status: 403,
      },
    );
    // A write grant is cut down when the member is demoted afterwards.
    await consent(editor.id, grantBody(f.projectId, ["graph:read", "graph:contribute"]));
    const writer = await access.authenticate(bearer(await jwt(editor.subject)));
    await expect(access.authorize(writer, f.projectId, "graph.contribute")).resolves.toBeTruthy();
    await w.owner.query(
      "UPDATE project_members SET role='viewer' WHERE project_id=$1 AND user_id=$2",
      [f.projectId, editor.id],
    );
    await expect(access.authorize(writer, f.projectId, "graph.contribute")).rejects.toMatchObject({
      status: 403,
    });
    // Removal ends the connection.
    await w.owner.query(
      "UPDATE project_members SET removed_at=now() WHERE project_id=$1 AND user_id=$2",
      [f.projectId, editor.id],
    );
    expect(await status(bearer(await jwt(editor.subject)))).toBe(401);
  });

  it("a new consent for the same client and project replaces the old one", async () => {
    const a = await project({ owner: "owner" });
    const owner = a.people["owner"] as Person;
    await consent(owner.id, grantBody(a.projectId, ["graph:read"]));
    await consent(owner.id, grantBody(a.projectId, ["graph:read", "graph:contribute"]));
    const principal = await access.authenticate(bearer(await jwt(owner.subject)));
    expect(await access.whoami(principal)).toMatchObject({
      scopes: ["graph:read", "graph:contribute"],
    });
    const active = (
      (await api.request("GET", "/v1/oauth/grants", { login: api.login(owner.id as never) }))
        .json as {
        grants: { status: string }[];
      }
    ).grants.filter((g) => g.status === "active");
    expect(active).toHaveLength(1);
  });

  it("a revoked newest grant is not bypassed by an older active one", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const older = (await consent(owner.id, grantBody(f.projectId, ["graph:read"]))).json as {
      id: string;
    };
    const newest = (await consent(owner.id, grantBody(f.projectId, ["graph:read"]))).json as {
      id: string;
    };
    // Make the older grant look active again, as a stale row would.
    await w.owner.query(
      `UPDATE access_tokens SET revoked_at = NULL WHERE grant_id =
         (SELECT agent_grant_id FROM oauth_grants WHERE id=$1)`,
      [older.id],
    );
    await w.owner.query(
      `UPDATE agent_grants SET revoked_at = NULL WHERE id =
         (SELECT agent_grant_id FROM oauth_grants WHERE id=$1)`,
      [older.id],
    );
    expect(await status(bearer(await jwt(owner.subject)))).toBe(200);
    await api.request("POST", `/v1/oauth/grants/${newest.id}/revoke`, {
      login: api.login(owner.id as never),
    });
    expect(await status(bearer(await jwt(owner.subject)))).toBe(401);
  });

  it("ends at the grant's expiry", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const created = (await consent(owner.id, grantBody(f.projectId, ["graph:read"]))).json as {
      id: string;
    };
    expect(await status(bearer(await jwt(owner.subject)))).toBe(200);
    await w.owner.query(
      `UPDATE access_tokens SET expires_at = now() WHERE grant_id =
         (SELECT agent_grant_id FROM oauth_grants WHERE id=$1)`,
      [created.id],
    );
    expect(await status(bearer(await jwt(owner.subject)))).toBe(401);
  });

  it("personal tokens work as before, are never listed as OAuth, and OAuth grants are not tokens", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const pat = await api.request("POST", `/v1/projects/${f.projectId}/tokens`, {
      login: api.login(owner.id as never),
      body: { label: "laptop", scopes: ["graph:read"] },
    });
    const { token } = pat.json as { token: string };
    expect(await status(bearer(token))).toBe(200);
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    expect(await status(bearer(token))).toBe(200);
    const tokens = await api.request("GET", `/v1/projects/${f.projectId}/tokens`, {
      login: api.login(owner.id as never),
    });
    expect((tokens.json as { tokens: { label: string }[] }).tokens.map((t) => t.label)).toEqual([
      "laptop",
    ]);
    // The OAuth connection's own token row holds the hash of a secret nobody has.
    const { rows } = await w.owner.query<{ n: number }>(
      `SELECT count(*)::int AS n FROM access_tokens t JOIN oauth_grants o ON o.agent_grant_id=t.grant_id`,
    );
    expect(rows[0]?.n).toBeGreaterThan(0);
  });

  it("with the flag off a bearer JWT is refused and the routes do not exist", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    const off = new AccessService(w.runtimePool);
    await expect(off.authenticate(bearer(await jwt(owner.subject)))).rejects.toMatchObject({
      status: 401,
    });
    const plain = await startApi(w);
    try {
      const login = plain.login(owner.id as never);
      expect((await plain.request("GET", "/v1/oauth/grants", { login })).status).toBe(404);
      expect(
        (
          await plain.request("POST", "/v1/oauth/grants", {
            login,
            body: grantBody(f.projectId, ["graph:read"]),
          })
        ).status,
      ).toBe(404);
    } finally {
      await plain.close();
    }
  });
});

describe("OAuth consent API guards", () => {
  it("needs a session and the CSRF token, and refuses cross-site requests", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const body = grantBody(f.projectId, ["graph:read"]);
    expect((await api.request("POST", "/v1/oauth/grants", { body })).status).toBe(401);
    expect((await api.request("GET", "/v1/oauth/grants")).status).toBe(401);
    const login = api.login(owner.id as never);
    expect(
      (
        await api.request("POST", "/v1/oauth/grants", {
          login,
          body,
          headers: { [CSRF_HEADER]: "wrong" },
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await api.request("POST", "/v1/oauth/grants", {
          login,
          body,
          headers: { origin: "https://evil.example.com" },
        })
      ).status,
    ).toBe(403);
    // A bearer token cannot create grants for itself.
    const pat = (
      await api.request("POST", `/v1/projects/${f.projectId}/tokens`, {
        login,
        body: { label: "x", scopes: ["graph:read"] },
      })
    ).json as { token: string };
    expect(
      (
        await api.request("POST", "/v1/oauth/grants", {
          body,
          headers: { authorization: bearer(pat.token) },
        })
      ).status,
    ).toBe(401);
    expect((await api.request("POST", "/v1/oauth/grants", { login, body })).status).toBe(201);
  });

  it("validates the request and needs membership", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    const outsider = await project({ owner: "owner" });
    const bad: Record<string, unknown>[] = [
      grantBody(f.projectId, []),
      grantBody(f.projectId, ["board:admin"]),
      grantBody(f.projectId, ["graph:read", "graph:read"]),
      grantBody(f.projectId, ["graph:read"], { client_id: "has space" }),
      grantBody(f.projectId, ["graph:read"], { client_id: "" }),
      grantBody(f.projectId, ["graph:read"], { client_name: "" }),
      grantBody(f.projectId, ["graph:read"], { client_name: "x".repeat(201) }),
      grantBody(f.projectId, ["graph:read"], { days: 0 }),
      grantBody(f.projectId, ["graph:read"], { days: 91 }),
      grantBody("not-a-uuid", ["graph:read"]),
    ];
    for (const body of bad)
      expect((await consent(owner.id, body)).status, JSON.stringify(body)).toBe(400);
    expect((await consent(owner.id, grantBody(outsider.projectId, ["graph:read"]))).status).toBe(
      403,
    );
  });
});

describe("the hook that sets the audience (migration 023)", () => {
  const run = async (claims: Record<string, unknown>) =>
    (
      await w.owner.query<{ out: { claims: Record<string, unknown> } }>(
        "SELECT cboard_oauth_access_token_hook($1::jsonb) AS out",
        [JSON.stringify({ user_id: "u", claims })],
      )
    ).rows[0]?.out.claims;

  it("changes nothing until a resource is configured", async () => {
    expect(await run({ aud: "authenticated", client_id: CLIENT })).toEqual({
      aud: "authenticated",
      client_id: CLIENT,
    });
  });

  it("sets the audience for client tokens only, once configured", async () => {
    await w.owner.query(
      `INSERT INTO oauth_resource_config(resource) VALUES($1)
       ON CONFLICT (singleton) DO UPDATE SET resource = excluded.resource`,
      [RESOURCE],
    );
    try {
      expect(await run({ aud: "authenticated", client_id: CLIENT, sub: "s" })).toEqual({
        aud: RESOURCE,
        client_id: CLIENT,
        sub: "s",
      });
      expect(await run({ aud: "authenticated", sub: "s" })).toEqual({
        aud: "authenticated",
        sub: "s",
      });
    } finally {
      await w.owner.query("DELETE FROM oauth_resource_config");
    }
  });

  it("ignores a non-string client_id and refuses an http resource off loopback", async () => {
    await w.owner.query(
      "INSERT INTO oauth_resource_config(resource) VALUES($1) ON CONFLICT (singleton) DO UPDATE SET resource = excluded.resource",
      [RESOURCE],
    );
    try {
      expect(await run({ aud: "authenticated", client_id: null })).toEqual({
        aud: "authenticated",
        client_id: null,
      });
      expect(await run({ aud: "authenticated", client_id: 5 })).toEqual({
        aud: "authenticated",
        client_id: 5,
      });
      for (const bad of ["http://cboard.example.com/mcp", "ftp://x/mcp", "https://a b/mcp"]) {
        await expect(
          w.owner.query("UPDATE oauth_resource_config SET resource=$1", [bad]),
        ).rejects.toMatchObject({ code: "23514" });
      }
      await w.owner.query("UPDATE oauth_resource_config SET resource='http://127.0.0.1:5394/mcp'");
      await w.owner.query("UPDATE oauth_resource_config SET resource='http://localhost:5394/mcp'");
    } finally {
      await w.owner.query("DELETE FROM oauth_resource_config");
    }
  });

  it("keeps the Data API roles out and the runtime role able to read grants", async () => {
    const { rows } = await w.owner.query<{ relname: string; rls: boolean }>(
      "SELECT relname, relrowsecurity AS rls FROM pg_class WHERE relname IN ('oauth_grants','oauth_resource_config')",
    );
    expect(rows.map((r) => r.rls)).toEqual([true, true]);
    await expect(w.runtimePool.query("SELECT count(*) FROM oauth_grants")).resolves.toBeTruthy();
    const f = await project({ owner: "owner" });
    await consent((f.people["owner"] as Person).id, grantBody(f.projectId, ["graph:read"]));
    const seen = await w.runtimePool.query("SELECT 1 FROM oauth_grants LIMIT 1");
    expect(seen.rows).toHaveLength(1);
    expect((await w.runtimePool.query("SELECT cboard_oauth_resource() AS r")).rows[0]).toEqual({
      r: null,
    });
  });

  it("is not callable by the runtime role or the public", async () => {
    await expect(
      w.runtimePool.query("SELECT cboard_oauth_access_token_hook('{}'::jsonb)"),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(w.runtimePool.query("SELECT * FROM oauth_resource_config")).rejects.toMatchObject({
      code: "42501",
    });
  });
});

describe("over HTTP and MCP", () => {
  it("serves whoami to an OAuth client and challenges everyone else", async () => {
    const f = await project({ owner: "owner" });
    const owner = f.people["owner"] as Person;
    await consent(owner.id, grantBody(f.projectId, ["graph:read"]));
    const secret = randomBytes(48);
    const verifier = createOAuthTokenVerifier({
      issuer: ISSUER,
      audience: RESOURCE,
      jwks: createLocalJWKSet({
        keys: [{ ...(await exportJWK(await publicOf(signingKey))), kid: "k1", alg: "ES256" }],
      }),
    });
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({
        pool: w.runtimePool,
        sessionSecret: secret,
        oauth: { verifier, resource: RESOURCE, issuer: ISSUER },
      }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const client = new Client({ name: "oauth-test", version: "1" });
    try {
      const headers = { authorization: bearer(await jwt(owner.subject)) };
      const res = await fetch(`${base}/v1/graph/whoami`, { headers });
      expect(res.status).toBe(200);
      expect(await res.json()).toMatchObject({
        project: { id: f.projectId },
        scopes: ["graph:read"],
      });
      await client.connect(
        new StreamableHTTPClientTransport(new URL(`${base}/mcp`), { requestInit: { headers } }),
      );
      const call = await client.callTool({ name: "whoami", arguments: {} });
      expect(call.isError).not.toBe(true);
      const denied = await fetch(`${base}/v1/graph/whoami`, {
        headers: { authorization: bearer(await jwt(owner.subject, { aud: "authenticated" })) },
      });
      expect(denied.status).toBe(401);
      expect(denied.headers.get("www-authenticate")).toContain(
        'resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp"',
      );
      const meta = await fetch(`${base}/.well-known/oauth-protected-resource/mcp`);
      expect(meta.status).toBe(200);
      // A project URL asks for sign-in at once; plain /mcp keeps its anonymous public reads.
      const init = (extra: Record<string, string>) =>
        fetch(`${base}${extra["path"] ?? ""}`, {
          method: "POST",
          headers: {
            "content-type": "application/json",
            accept: "application/json, text/event-stream",
            ...(extra["authorization"] ? { authorization: extra["authorization"] } : {}),
          },
          body: JSON.stringify({
            jsonrpc: "2.0",
            id: 1,
            method: "initialize",
            params: {
              protocolVersion: "2025-06-18",
              capabilities: {},
              clientInfo: { name: "t", version: "1" },
            },
          }),
        });
      const projectPath = `/mcp/p/${f.projectId}`;
      const bare = await init({ path: projectPath });
      expect(bare.status).toBe(401);
      expect(bare.headers.get("www-authenticate")).toBe(
        `Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource${projectPath}"`,
      );
      const signedIn = await init({ path: projectPath, authorization: headers.authorization });
      expect(signedIn.status).toBe(200);
      expect((await init({ path: "/mcp" })).status).not.toBe(401);
    } finally {
      await client.close();
      server.close();
    }
  });
});

describe("one URL per project: /mcp/p/<id>", () => {
  async function twoProjects() {
    const a = await project({ owner: "owner" });
    const owner = a.people["owner"] as Person;
    const b = await seedProject(w, "private", {});
    await w.owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [
      b.projectId,
      owner.id,
    ]);
    return { a: a.projectId, b: b.projectId, owner };
  }
  const forProject = async (subject: string, projectId: string) => {
    try {
      const principal = await access.authenticate(bearer(await jwt(subject)), projectId);
      return principal.kind === "agent" ? (await access.whoami(principal)).project.id : "anon";
    } catch (error) {
      if (error instanceof AccessError) return error.status;
      throw error;
    }
  };

  it("each project URL reaches its own grant, whatever the newest consent is", async () => {
    const { a, b, owner } = await twoProjects();
    await consent(owner.id, grantBody(a, ["graph:read"]));
    await consent(owner.id, grantBody(b, ["graph:read"]));
    expect(await forProject(owner.subject, a)).toBe(a);
    expect(await forProject(owner.subject, b)).toBe(b);
    // Plain /mcp is unchanged: the newest consent of the pair.
    const plain = await access.authenticate(bearer(await jwt(owner.subject)));
    expect((await access.whoami(plain)).project.id).toBe(b);
  });

  it("is refused with 401 and a clear message when the client has no grant for the project", async () => {
    const { a, b, owner } = await twoProjects();
    await consent(owner.id, grantBody(a, ["graph:read"]));
    expect(await forProject(owner.subject, b)).toBe(401);
    await expect(access.authenticate(bearer(await jwt(owner.subject)), b)).rejects.toMatchObject({
      message: "This app is not connected to this project. Sign in again and pick it.",
    });
  });

  it("a new consent for a project replaces only that project's grant", async () => {
    const { a, b, owner } = await twoProjects();
    const first = (await consent(owner.id, grantBody(a, ["graph:read"]))).json as { id: string };
    await consent(owner.id, grantBody(b, ["graph:read"]));
    const second = (await consent(owner.id, grantBody(a, ["graph:read"]))).json as { id: string };
    const grants = (
      (await api.request("GET", "/v1/oauth/grants", { login: api.login(owner.id as never) }))
        .json as {
        grants: { id: string; project_id: string; status: string }[];
      }
    ).grants.filter((g) => [a, b].includes(g.project_id));
    const active = grants.filter((g) => g.status === "active");
    expect(active.map((g) => g.id)).toContain(second.id);
    expect(active.filter((g) => g.project_id === a)).toHaveLength(1);
    expect(active.filter((g) => g.project_id === b)).toHaveLength(1);
    expect(grants.find((g) => g.id === first.id)?.status).toBe("revoked");
    expect(await forProject(owner.subject, a)).toBe(a);
    expect(await forProject(owner.subject, b)).toBe(b);
  });

  it("a revoked newest grant is not bypassed by an older one, per project", async () => {
    const { a, b, owner } = await twoProjects();
    await consent(owner.id, grantBody(a, ["graph:read"]));
    const older = (await consent(owner.id, grantBody(b, ["graph:read"]))).json as { id: string };
    const newest = (await consent(owner.id, grantBody(b, ["graph:read"]))).json as { id: string };
    // Make the older grant look active again, as a stale row would.
    await w.owner.query(
      `UPDATE access_tokens SET revoked_at = NULL WHERE grant_id =
         (SELECT agent_grant_id FROM oauth_grants WHERE id=$1)`,
      [older.id],
    );
    await w.owner.query(
      `UPDATE agent_grants SET revoked_at = NULL WHERE id =
         (SELECT agent_grant_id FROM oauth_grants WHERE id=$1)`,
      [older.id],
    );
    expect(await forProject(owner.subject, b)).toBe(b);
    await api.request("POST", `/v1/oauth/grants/${newest.id}/revoke`, {
      login: api.login(owner.id as never),
    });
    expect(await forProject(owner.subject, b)).toBe(401);
    expect(await forProject(owner.subject, a)).toBe(a);
  });

  it("a personal token works on its own project URL and gets 403 on another", async () => {
    const { a, b, owner } = await twoProjects();
    const pat = await api.request("POST", `/v1/projects/${a}/tokens`, {
      login: api.login(owner.id as never),
      body: { label: "laptop", scopes: ["graph:read"] },
    });
    const { token } = pat.json as { token: string };
    expect((await access.authenticate(bearer(token), a)).kind).toBe("agent");
    expect((await access.authenticate(bearer(token))).kind).toBe("agent");
    await expect(access.authenticate(bearer(token), b)).rejects.toMatchObject({ status: 403 });
    await expect(access.authenticate(bearer(token), b)).rejects.toThrow(/another project/);
  });

  it("serves MCP, metadata and challenges over HTTP", async () => {
    const { a, b, owner } = await twoProjects();
    await consent(owner.id, grantBody(a, ["graph:read"]));
    await consent(owner.id, grantBody(b, ["graph:read"]));
    const secret = randomBytes(48);
    const verifier = createOAuthTokenVerifier({
      issuer: ISSUER,
      audience: RESOURCE,
      jwks: createLocalJWKSet({
        keys: [{ ...(await exportJWK(await publicOf(signingKey))), kid: "k1", alg: "ES256" }],
      }),
    });
    const server = createServer({
      db: w.db,
      sessionSecret: secret,
      handler: createGraphHandler({
        pool: w.runtimePool,
        sessionSecret: secret,
        oauth: { verifier, resource: RESOURCE, issuer: ISSUER },
      }),
    });
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const base = `http://127.0.0.1:${String((server.address() as AddressInfo).port)}`;
    const headers = { authorization: bearer(await jwt(owner.subject)) };
    try {
      for (const id of [a, b]) {
        const client = new Client({ name: "oauth-test", version: "1" });
        await client.connect(
          new StreamableHTTPClientTransport(new URL(`${base}/mcp/p/${id}`), {
            requestInit: { headers },
          }),
        );
        try {
          const call = await client.callTool({ name: "whoami", arguments: {} });
          expect(JSON.stringify(call.content)).toContain(id);
        } finally {
          await client.close();
        }
      }
      const meta = await fetch(`${base}/.well-known/oauth-protected-resource/mcp/p/${a}`);
      expect(meta.status).toBe(200);
      expect(await meta.json()).toEqual({
        resource: `${RESOURCE}/p/${a}`,
        authorization_servers: [ISSUER],
        bearer_methods_supported: ["header"],
      });
      const other = await seedProject(w, "private", {});
      const refused = await fetch(`${base}/mcp/p/${other.projectId}`, {
        method: "POST",
        headers: { ...headers, "content-type": "application/json" },
        body: "{}",
      });
      expect(refused.status).toBe(401);
      expect(refused.headers.get("www-authenticate")).toBe(
        `Bearer realm="cboard", resource_metadata="https://cboard.example.com/.well-known/oauth-protected-resource/mcp/p/${other.projectId}", error="invalid_token"`,
      );
      expect(((await refused.json()) as { error: { message: string } }).error.message).toContain(
        "not connected to this project",
      );
      expect((await fetch(`${base}/mcp/p/not-a-uuid`, { headers })).status).toBe(404);
    } finally {
      server.close();
    }
  });
});

async function publicOf(key: CryptoKey): Promise<CryptoKey> {
  // Derives the public half of the test key (an ES256 JWK without its private part).
  const jwk = await exportJWK(key);
  delete jwk.d;
  const { importJWK } = await import("jose");
  return (await importJWK({ ...jwk, alg: "ES256" }, "ES256")) as CryptoKey;
}
