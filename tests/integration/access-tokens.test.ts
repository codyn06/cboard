import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AccessError, AccessService } from "../../packages/access/dist/index.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { seedProject } from "./board-helpers.js";
import { World } from "./harness.js";

// #33: members issue, list and revoke their own access tokens from a signed-in session.
// Migration 010 enforces scope limits and lifetimes in SECURITY DEFINER functions.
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

interface Issued {
  token: string;
  id: string;
  label: string;
  scopes: string[];
  expires_at: string;
}
interface Listed {
  id: string;
  label: string;
  scopes: string[];
  status: "active" | "expired" | "revoked";
}

const login = (user: string) => api.login(user as Uuid);
const tokensPath = (project: string) => `/v1/projects/${project}/tokens`;
const issue = (project: string, user: string, body: unknown) =>
  api.request("POST", tokensPath(project), { login: login(user), body });
const list = async (project: string, user: string) => {
  const res = await api.request("GET", tokensPath(project), { login: login(user) });
  expect(res.status).toBe(200);
  return (res.json as { tokens: Listed[] }).tokens;
};
const authOk = async (token: string) => {
  try {
    await access.authenticate(`Bearer ${token}`);
    return true;
  } catch (error) {
    if (error instanceof AccessError && error.status === 401) return false;
    throw error;
  }
};

describe("access tokens API", () => {
  it("issues a token shown once, which then authenticates for its project and scopes", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const res = await issue(f.projectId, owner, {
      label: "laptop agent",
      scopes: ["graph:read", "graph:contribute"],
      days: 30,
    });
    expect(res.status).toBe(201);
    expect(res.headers.get("cache-control")).toBe("no-store");
    const issued = res.json as Issued;
    expect(issued.token).toMatch(/^cbp_[A-Za-z0-9_-]{43}$/);
    expect(issued.scopes).toEqual(["graph:read", "graph:contribute"]);

    const principal = await access.authenticate(`Bearer ${issued.token}`);
    expect(principal).toMatchObject({ kind: "agent", userId: owner, tokenId: issued.id });
    await expect(
      access.authorize(principal, f.projectId, "graph.contribute"),
    ).resolves.toBeTruthy();
    await expect(access.authorize(principal, f.projectId, "board.read")).rejects.toMatchObject({
      status: 404, // no board:read scope: boards are not visible at all
    });

    // Shown once: the list never contains the secret, and only its hash is stored.
    const listing = await api.request("GET", tokensPath(f.projectId), {
      login: login(owner),
    });
    expect(listing.text).not.toContain(issued.token);
    expect((listing.json as { tokens: Listed[] }).tokens).toEqual([
      expect.objectContaining({ id: issued.id, label: "laptop agent", status: "active" }),
    ]);
    const stored = await w.owner.query<{ token_hash: string }>(
      "SELECT token_hash FROM access_tokens WHERE id=$1",
      [issued.id],
    );
    expect(stored.rows[0]?.token_hash).not.toContain(issued.token.slice(4));
  });

  it("fails on the next request after revocation", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const issued = (await issue(f.projectId, owner, { label: "a", scopes: ["graph:read"] }))
      .json as Issued;
    expect(await authOk(issued.token)).toBe(true);
    const revoke = await api.request("POST", `${tokensPath(f.projectId)}/${issued.id}/revoke`, {
      login: login(owner),
    });
    expect(revoke.status).toBe(200);
    expect(await authOk(issued.token)).toBe(false);
    expect((await list(f.projectId, owner))[0]?.status).toBe("revoked");
    // Revoking again finds no active token.
    const again = await api.request("POST", `${tokensPath(f.projectId)}/${issued.id}/revoke`, {
      login: login(owner),
    });
    expect(again.status).toBe(404);
  });

  it("fails on the next request after expiry", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const issued = (await issue(f.projectId, owner, { label: "a", scopes: ["graph:read"] }))
      .json as Issued;
    expect(await authOk(issued.token)).toBe(true);
    await w.owner.query("UPDATE access_tokens SET expires_at = now() WHERE id=$1", [issued.id]);
    expect(await authOk(issued.token)).toBe(false);
    expect((await list(f.projectId, owner))[0]?.status).toBe("expired");
  });

  it("limits scopes by role: viewers get read scopes only", async () => {
    const f = await seedProject(w, "private", { owner: "owner", viewer: "viewer" });
    const viewer = f.users["viewer"] ?? "";
    for (const scope of ["graph:contribute", "graph:context", "board:write"]) {
      const res = await issue(f.projectId, viewer, { label: "v", scopes: ["graph:read", scope] });
      expect(res.status).toBe(403);
    }
    const ok = await issue(f.projectId, viewer, {
      label: "v",
      scopes: ["graph:read", "board:read"],
    });
    expect(ok.status).toBe(201);
    const principal = await access.authenticate(`Bearer ${(ok.json as Issued).token}`);
    await expect(access.authorize(principal, f.projectId, "board.read")).resolves.toBeTruthy();
    await expect(
      access.authorize(principal, f.projectId, "graph.contribute"),
    ).rejects.toMatchObject({ status: 403 });
  });

  it("rejects unknown scopes, empty scopes, bad labels and bad lifetimes", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    for (const body of [
      { label: "x", scopes: ["admin"] },
      { label: "x", scopes: [] },
      { label: "x", scopes: ["graph:read", "graph:read"] },
      { label: "", scopes: ["graph:read"] },
      { label: "x".repeat(101), scopes: ["graph:read"] },
      { label: "x", scopes: ["graph:read"], days: 0 },
      { label: "x", scopes: ["graph:read"], days: 91 },
      { label: "x", scopes: ["graph:read"], days: 1.5 },
    ]) {
      expect((await issue(f.projectId, owner, body)).status).toBe(400);
    }
  });

  it("is limited to members, and each member sees and revokes only their own tokens", async () => {
    const f = await seedProject(w, "private", { owner: "owner", editor: "editor" });
    const owner = f.users["owner"] ?? "";
    const editor = f.users["editor"] ?? "";
    const outsider = newId();
    expect(
      (await issue(f.projectId, outsider, { label: "x", scopes: ["graph:read"] })).status,
    ).toBe(403);
    expect(
      (await api.request("GET", tokensPath(f.projectId), { login: login(outsider) })).status,
    ).toBe(403);
    expect((await api.request("GET", tokensPath(f.projectId))).status).toBe(401);

    const mine = (await issue(f.projectId, editor, { label: "e", scopes: ["graph:read"] }))
      .json as Issued;
    expect(await list(f.projectId, owner)).toEqual([]);
    const steal = await api.request("POST", `${tokensPath(f.projectId)}/${mine.id}/revoke`, {
      login: login(owner),
    });
    expect(steal.status).toBe(404);
    expect(await authOk(mine.token)).toBe(true);
  });

  it("stops working when the member is removed", async () => {
    const f = await seedProject(w, "private", { owner: "owner", editor: "editor" });
    const editor = f.users["editor"] ?? "";
    const issued = (await issue(f.projectId, editor, { label: "e", scopes: ["graph:read"] }))
      .json as Issued;
    await w.owner.query(
      "UPDATE project_members SET removed_at=now() WHERE project_id=$1 AND user_id=$2",
      [f.projectId, editor],
    );
    expect(await authOk(issued.token)).toBe(false);
  });

  it("requires the CSRF token to issue", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = login(f.users["owner"] ?? "");
    const res = await api.request("POST", tokensPath(f.projectId), {
      login: owner,
      body: { label: "x", scopes: ["graph:read"] },
      headers: { "x-cboard-csrf": undefined },
    });
    expect(res.status).toBe(403);
  });

  it("refuses a direct write as the runtime role", async () => {
    await expect(
      w.db.pool.query("UPDATE access_tokens SET revoked_at = NULL WHERE false"),
    ).rejects.toMatchObject({ code: "42501" });
  });
});
