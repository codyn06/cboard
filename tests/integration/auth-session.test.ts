import { AccessService } from "@cboard/access";
import { createSupabaseVerifier, type AccountProvisioner } from "@cboard/api";
import { newId } from "@cboard/contracts";
import { SignJWT, createLocalJWKSet, exportJWK, generateKeyPair, type JWK } from "jose";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { startApi, type Login, type RunningApi } from "./api-helpers.js";
import { seedProject } from "./board-helpers.js";
import { World } from "./harness.js";

// #29: Supabase token exchange, invite-only sign-in and the members API over HTTP.
const ISSUER = "https://test.supabase.co/auth/v1";
let w: World;
let api: RunningApi;
let key: CryptoKey;
let jwk: JWK;
/** Addresses the fake Supabase already knows; ensureAccount adds to it. */
const supabaseAccounts = new Set<string>();

beforeAll(async () => {
  w = await World.create();
  const pair = await generateKeyPair("ES256", { extractable: true });
  key = pair.privateKey;
  jwk = { ...(await exportJWK(pair.publicKey)), kid: "k1", alg: "ES256" };
  const accountProvisioner: AccountProvisioner = {
    ensureAccount: (email) => {
      if (supabaseAccounts.has(email)) return Promise.resolve("exists");
      supabaseAccounts.add(email);
      return Promise.resolve("created");
    },
  };
  api = await startApi(w, {
    auth: {
      verifier: createSupabaseVerifier({
        issuer: ISSUER,
        jwks: createLocalJWKSet({ keys: [jwk] }),
      }),
      publicConfig: {
        supabaseUrl: "https://test.supabase.co",
        publishableKey: "sb_publishable_x",
        emailSignIn: false,
      },
      accountProvisioner,
    },
  });
});
afterAll(async () => {
  await api.close();
  await w.close();
});

const unique = () => `u${newId().slice(-12)}@example.com`;
const accessToken = (subject: string, email: string, signer = key) =>
  new SignJWT({ sub: subject, email, role: "authenticated" })
    .setProtectedHeader({ alg: "ES256", kid: "k1" })
    .setIssuer(ISSUER)
    .setAudience("authenticated")
    .setIssuedAt()
    .setExpirationTime("1h")
    .sign(signer);

async function exchange(subject: string, email: string) {
  return api.request("POST", "/v1/auth/session", {
    body: { access_token: await accessToken(subject, email) },
  });
}

/** Turns a successful exchange into a Login for later requests. */
function loginFrom(response: { headers: Headers; json: unknown }): Login {
  const setCookie = response.headers.get("set-cookie") ?? "";
  const cookie = setCookie.split(";")[0] ?? "";
  return {
    cookie,
    cookieValue: cookie.split("=")[1] ?? "",
    csrf: (response.json as { csrf_token: string }).csrf_token,
  };
}

describe("POST /v1/auth/session", () => {
  it("publishes the public Supabase config", async () => {
    const r = await api.request("GET", "/v1/auth/config");
    expect(r.status).toBe(200);
    expect(r.json).toEqual({
      supabase_url: "https://test.supabase.co",
      publishable_key: "sb_publishable_x",
      email_signin: false,
      dev_login: false,
    });
  });

  it("publishes email_signin true when the server enables it", async () => {
    const on = await startApi(w, {
      auth: {
        verifier: createSupabaseVerifier({
          issuer: ISSUER,
          jwks: createLocalJWKSet({ keys: [jwk] }),
        }),
        publicConfig: {
          supabaseUrl: "https://test.supabase.co",
          publishableKey: "sb_publishable_x",
          emailSignIn: true,
        },
      },
    });
    try {
      const r = await on.request("GET", "/v1/auth/config");
      expect(r.json).toMatchObject({ email_signin: true });
    } finally {
      await on.close();
    }
  });

  it("refuses an uninvited account with 403 NOT_INVITED and no cookie", async () => {
    const r = await exchange(`sub-${newId()}`, unique());
    expect(r.status).toBe(403);
    expect(r.json).toMatchObject({ error: { code: "NOT_INVITED" } });
    expect(r.headers.get("set-cookie")).toBeNull();
  });

  it("refuses a token from another key, and a missing token", async () => {
    const other = (await generateKeyPair("ES256")).privateKey;
    const r = await api.request("POST", "/v1/auth/session", {
      body: { access_token: await accessToken("s", unique(), other) },
    });
    expect(r.status).toBe(401);
    expect(r.json).toMatchObject({ error: { code: "INVALID_TOKEN" } });
    expect((await api.request("POST", "/v1/auth/session", { body: {} })).status).toBe(400);
  });

  it("refuses a cross-site exchange", async () => {
    const r = await api.request("POST", "/v1/auth/session", {
      body: { access_token: await accessToken("s", unique()) },
      headers: { origin: "https://evil.example" },
    });
    expect(r.status).toBe(403);
    expect(r.json).toMatchObject({ error: { code: "CROSS_SITE_REJECTED" } });
  });

  it("invited: issues the session cookie, grants the role, and /v1/session shows the email", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const email = unique();
    const owner = api.login(f.users["owner"] as never);
    const inv = await api.request("POST", `/v1/projects/${f.projectId}/invitations`, {
      login: owner,
      body: { email, role: "editor" },
    });
    expect(inv.status).toBe(201);
    // The account is set up for the invitee; no sign-in link is returned to the inviter.
    expect(inv.json).toMatchObject({ account: "created" });
    expect(inv.json).not.toHaveProperty("link");
    expect(supabaseAccounts.has(email)).toBe(true);

    const r = await exchange(`sub-${newId()}`, email);
    expect(r.status).toBe(201);
    const setCookie = r.headers.get("set-cookie") ?? "";
    expect(setCookie).toMatch(/^cboard_session=v1\./);
    expect(setCookie).toMatch(/HttpOnly/);
    expect(setCookie).toMatch(/SameSite=Strict/);
    const login = loginFrom(r);
    const session = await api.request("GET", "/v1/session", { login });
    expect(session.json).toMatchObject({
      email,
      principal_id: (r.json as { principal_id: string }).principal_id,
    });

    const members = await api.request("GET", `/v1/projects/${f.projectId}/members`, {
      login: owner,
    });
    expect(
      (members.json as { members: { email: string | null; role: string }[] }).members,
    ).toContainEqual(expect.objectContaining({ email, role: "editor" }));
  });
});

describe("members API", () => {
  it("is limited to owners and admins", async () => {
    const f = await seedProject(w, "private", { owner: "owner", editor: "editor" });
    const editor = api.login(f.users["editor"] as never);
    expect(
      (await api.request("GET", `/v1/projects/${f.projectId}/members`, { login: editor })).status,
    ).toBe(403);
    const r = await api.request("POST", `/v1/projects/${f.projectId}/invitations`, {
      login: editor,
      body: { email: unique(), role: "viewer" },
    });
    expect(r.status).toBe(403);
    expect((await api.request("GET", `/v1/projects/${f.projectId}/members`)).status).toBe(401);
  });

  it("validates invitations", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = api.login(f.users["owner"] as never);
    for (const body of [
      { email: "nope", role: "viewer" },
      { email: unique(), role: "owner" },
      { email: unique(), role: "viewer", days: 90 },
    ]) {
      const r = await api.request("POST", `/v1/projects/${f.projectId}/invitations`, {
        login: owner,
        body,
      });
      expect(r.status).toBe(400);
    }
  });

  it("re-inviting an address with an account reports it and hands out nothing", async () => {
    const a = await seedProject(w, "private", { owner: "owner" });
    const email = unique();
    await api.request("POST", `/v1/projects/${a.projectId}/invitations`, {
      login: api.login(a.users["owner"] as never),
      body: { email, role: "viewer" },
    });
    const subject = `sub-${newId()}`;
    expect((await exchange(subject, email)).status).toBe(201);
    const b = await seedProject(w, "private", { owner: "owner" });
    const inv = await api.request("POST", `/v1/projects/${b.projectId}/invitations`, {
      login: api.login(b.users["owner"] as never),
      body: { email, role: "editor" },
    });
    expect(inv.status).toBe(201);
    expect(inv.json).toMatchObject({ account: "exists" });
    expect(JSON.stringify(inv.json)).not.toMatch(/https?:\/\//);
    // Their next sign-in accepts the new invitation.
    const again = await exchange(subject, email);
    const user = (again.json as { principal_id: string }).principal_id;
    const role = await w.owner.query<{ role: string }>(
      "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2",
      [b.projectId, user],
    );
    expect(role.rows).toEqual([{ role: "editor" }]);
  });

  it("revokes an invitation so it can no longer be used", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = api.login(f.users["owner"] as never);
    const email = unique();
    const inv = await api.request("POST", `/v1/projects/${f.projectId}/invitations`, {
      login: owner,
      body: { email, role: "viewer" },
    });
    const id = (inv.json as { invitation: { id: string } }).invitation.id;
    // Links are issued once, at creation; there is no route to re-issue one.
    const relink = await api.request("POST", `/v1/projects/${f.projectId}/invitations/${id}/link`, {
      login: owner,
    });
    expect(relink.status).toBe(404);
    const revoke = await api.request(
      "POST",
      `/v1/projects/${f.projectId}/invitations/${id}/revoke`,
      {
        login: owner,
      },
    );
    expect(revoke.status).toBe(200);
    expect((await exchange(`sub-${newId()}`, email)).status).toBe(403);
  });

  it("removal takes effect on the member's next request", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = api.login(f.users["owner"] as never);
    const email = unique();
    await api.request("POST", `/v1/projects/${f.projectId}/invitations`, {
      login: owner,
      body: { email, role: "admin" },
    });
    const r = await exchange(`sub-${newId()}`, email);
    const member = loginFrom(r);
    const user = (r.json as { principal_id: string }).principal_id;
    const access = new AccessService(w.runtimePool);
    await expect(
      access.authorize({ kind: "human", id: user }, f.projectId, "graph.read"),
    ).resolves.toBeDefined();
    expect(
      (await api.request("GET", `/v1/projects/${f.projectId}/members`, { login: member })).status,
    ).toBe(200);

    const removed = await api.request(
      "POST",
      `/v1/projects/${f.projectId}/members/${user}/remove`,
      {
        login: owner,
      },
    );
    expect(removed.status).toBe(200);
    // Same, still-valid cookie: refused on the next request.
    expect(
      (await api.request("GET", `/v1/projects/${f.projectId}/members`, { login: member })).status,
    ).toBe(403);
    await expect(
      access.authorize({ kind: "human", id: user }, f.projectId, "graph.read"),
    ).rejects.toMatchObject({ status: 404 });
  });

  it("does not let an admin remove the owner", async () => {
    const f = await seedProject(w, "private", { owner: "owner", admin: "admin" });
    const admin = api.login(f.users["admin"] as never);
    const r = await api.request(
      "POST",
      `/v1/projects/${f.projectId}/members/${f.users["owner"] ?? ""}/remove`,
      { login: admin },
    );
    expect(r.status).toBe(403);
  });
});

describe("change a member's role (#138)", () => {
  const setRole = (project: string, user: string, login: Login | undefined, role: unknown) =>
    api.request("POST", `/v1/projects/${project}/members/${user}/role`, {
      ...(login ? { login } : {}),
      body: { role },
    });
  const roleNow = async (project: string, user: string) =>
    (
      await w.owner.query<{ role: string }>(
        "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2 AND removed_at IS NULL",
        [project, user],
      )
    ).rows[0]?.role;
  const seed = () =>
    seedProject(w, "private", {
      owner: "owner",
      admin: "admin",
      editor: "editor",
      viewer: "viewer",
    });

  it("the owner changes any non-owner role in place, effective on the next request", async () => {
    const f = await seed();
    const owner = api.login(f.users["owner"] as never);
    const editor = f.users["editor"] ?? "";
    const editorLogin = api.login(editor as never);
    const board = `/v1/projects/${f.projectId}/members`;
    expect((await api.request("GET", board, { login: editorLogin })).status).toBe(403);
    for (const role of ["viewer", "admin", "editor"] as const) {
      const r = await setRole(f.projectId, editor, owner, role);
      expect(r.status).toBe(200);
      expect(r.json).toEqual({ ok: true, role });
      expect(await roleNow(f.projectId, editor)).toBe(role);
      // Still one active membership row: no remove and re-invite.
      const rows = await w.owner.query(
        "SELECT 1 FROM project_members WHERE project_id=$1 AND user_id=$2",
        [f.projectId, editor],
      );
      expect(rows.rowCount).toBe(1);
      expect((await api.request("GET", board, { login: editorLogin })).status).toBe(
        role === "admin" ? 200 : 403,
      );
    }
    expect((await setRole(f.projectId, f.users["admin"] ?? "", owner, "viewer")).status).toBe(200);
    expect(await roleNow(f.projectId, f.users["admin"] ?? "")).toBe("viewer");
  });

  it("an admin changes editor and viewer roles, but never grants or touches admin", async () => {
    const f = await seed();
    const admin = api.login(f.users["admin"] as never);
    const editor = f.users["editor"] ?? "";
    expect((await setRole(f.projectId, editor, admin, "viewer")).status).toBe(200);
    expect(await roleNow(f.projectId, editor)).toBe("viewer");
    expect((await setRole(f.projectId, editor, admin, "editor")).status).toBe(200);
    // No escalation above the admin's own role.
    expect((await setRole(f.projectId, editor, admin, "admin")).status).toBe(403);
    expect(await roleNow(f.projectId, editor)).toBe("editor");
    // Nor demoting an admin, itself included.
    expect((await setRole(f.projectId, f.users["admin"] ?? "", admin, "viewer")).status).toBe(403);
    expect(await roleNow(f.projectId, f.users["admin"] ?? "")).toBe("admin");
  });

  it("the owner is never demoted or reassigned, and ownership is not grantable", async () => {
    const f = await seed();
    const ownerId = f.users["owner"] ?? "";
    for (const login of [api.login(ownerId as never), api.login(f.users["admin"] as never)]) {
      expect((await setRole(f.projectId, ownerId, login, "viewer")).status).toBe(403);
      expect((await setRole(f.projectId, ownerId, login, "admin")).status).toBe(403);
    }
    expect(await roleNow(f.projectId, ownerId)).toBe("owner");
    const owner = api.login(ownerId as never);
    expect((await setRole(f.projectId, f.users["editor"] ?? "", owner, "owner")).status).toBe(400);
    expect(await roleNow(f.projectId, f.users["editor"] ?? "")).toBe("editor");
  });

  it("editors, viewers and anonymous callers cannot change roles", async () => {
    const f = await seed();
    const viewer = f.users["viewer"] ?? "";
    for (const name of ["editor", "viewer"]) {
      const login = api.login(f.users[name] as never);
      expect((await setRole(f.projectId, viewer, login, "editor")).status).toBe(403);
    }
    expect((await setRole(f.projectId, viewer, undefined, "editor")).status).toBe(401);
    expect(await roleNow(f.projectId, viewer)).toBe("viewer");
    // A member of another project has no say here.
    const other = await seedProject(w, "private", { owner: "owner" });
    const outsider = api.login(other.users["owner"] as never);
    expect((await setRole(f.projectId, viewer, outsider, "editor")).status).toBe(403);
    expect(await roleNow(f.projectId, viewer)).toBe("viewer");
  });

  it("validates the role and the target", async () => {
    const f = await seed();
    const owner = api.login(f.users["owner"] as never);
    const editor = f.users["editor"] ?? "";
    for (const role of ["superuser", "", null, 7]) {
      expect((await setRole(f.projectId, editor, owner, role)).status).toBe(400);
    }
    expect((await setRole(f.projectId, "not-a-uuid", owner, "viewer")).status).toBe(400);
    expect((await setRole(f.projectId, newId(), owner, "viewer")).status).toBe(404);
    await api.request("POST", `/v1/projects/${f.projectId}/members/${editor}/remove`, {
      login: owner,
    });
    expect((await setRole(f.projectId, editor, owner, "viewer")).status).toBe(404);
  });

  it("is refused on an archived project", async () => {
    const f = await seed();
    const owner = api.login(f.users["owner"] as never);
    await w.owner.query(
      "UPDATE projects SET archived_at = now(), archived_visibility = visibility WHERE id=$1",
      [f.projectId],
    );
    const r = await setRole(f.projectId, f.users["editor"] ?? "", owner, "viewer");
    expect(r.status).toBe(409);
    expect(r.json).toMatchObject({ error: { code: "PROJECT_ARCHIVED" } });
    expect(await roleNow(f.projectId, f.users["editor"] ?? "")).toBe("editor");
  });
});

describe("without auth configured", () => {
  it("answers 404 for the auth routes", async () => {
    const plain = await startApi(w);
    try {
      expect((await plain.request("GET", "/v1/auth/config")).status).toBe(404);
      expect(
        (await plain.request("POST", "/v1/auth/session", { body: { access_token: "x" } })).status,
      ).toBe(404);
    } finally {
      await plain.close();
    }
  });
});
