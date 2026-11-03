/* eslint-disable @typescript-eslint/no-unsafe-member-access, @typescript-eslint/no-unsafe-assignment, @typescript-eslint/no-explicit-any, @typescript-eslint/no-unsafe-call, @typescript-eslint/no-unsafe-return, @typescript-eslint/restrict-template-expressions, @typescript-eslint/no-non-null-assertion -- test code reads untyped JSON responses */
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { SEED_IDS, SEED_TOKENS } from "../server/seed";
import { api, startServer, type TestServer } from "./helpers";

let srv: TestServer;
beforeAll(async () => {
  srv = await startServer();
});
afterAll(async () => {
  await srv.close();
});

describe("visibility", () => {
  it("7. anonymous cannot see or fetch the private project but can read the public one", async () => {
    const list = await api(srv, "/api/projects");
    expect(list.json.projects.map((p: any) => p.project.id)).toEqual([SEED_IDS.publicProject]);
    for (const path of [
      `/api/projects/${SEED_IDS.privateProject}`,
      `/api/boards/${SEED_IDS.privateHuman}`,
      `/api/projects/${SEED_IDS.privateProject}/graph`,
      `/api/projects/${SEED_IDS.privateProject}/views/prd`,
      `/api/projects/${SEED_IDS.privateProject}/activity`,
    ]) {
      expect((await api(srv, path)).status).toBe(404);
    }
    const pub = await api(srv, `/api/projects/${SEED_IDS.publicProject}`);
    expect(pub.status).toBe(200);
    expect(pub.json).toMatchObject({ role: null, canEdit: false, canShare: false });
    expect(
      (await api(srv, `/api/boards/${SEED_IDS.publicHuman}`)).json.elements.length,
    ).toBeGreaterThan(3);
    srv.store.state.users.eve = { id: "eve", name: "Eve", color: "#000" };
    expect(
      (await api(srv, `/api/projects/${SEED_IDS.privateProject}`, { user: "eve" })).status,
    ).toBe(404);
    expect(
      (await api(srv, `/api/projects/${SEED_IDS.publicProject}`, { user: "eve" })).json.canEdit,
    ).toBe(false);
  });

  it("7b. anonymous graph read omits project_context nodes; members see them", async () => {
    const P = SEED_IDS.publicProject;
    const anon = (await api(srv, `/api/projects/${P}/graph?limit=300`)).json;
    expect(anon.nodes.some((n: any) => n.layer === "project_context")).toBe(false);
    expect(anon.nodes.length).toBeGreaterThan(15);
    const member = (await api(srv, `/api/projects/${P}/graph?limit=300`, { user: "riya" })).json;
    const ctx = member.nodes.filter((n: any) => n.layer === "project_context");
    expect(ctx.length).toBe(3);
    expect(member.edges.some((e: any) => e.type === "contains")).toBe(true);
    expect(anon.edges.some((e: any) => e.type === "contains")).toBe(false);
    expect((await api(srv, `/api/graph/nodes/${ctx[0].id}`)).status).toBe(404);
    expect((await api(srv, `/api/graph/nodes/${ctx[0].id}`, { user: "riya" })).status).toBe(200);
    const byLayer = (await api(srv, `/api/projects/${P}/graph?layers=project_context`)).json;
    expect(byLayer.nodes).toHaveLength(0);
  });
});

describe("tokens and sharing", () => {
  it("8. a revoked token is refused on the next request", async () => {
    const created = await api(srv, `/api/projects/${SEED_IDS.privateProject}/tokens`, {
      user: "dana",
      body: { label: "to revoke" },
    });
    const token = created.json.token as string;
    expect((await api(srv, `/api/boards/${SEED_IDS.privateAi}`, { token })).status).toBe(200);
    const rev = await api(
      srv,
      `/api/projects/${SEED_IDS.privateProject}/tokens/${created.json.id}/revoke`,
      { user: "dana", body: {} },
    );
    expect(rev.json.revokedAt).toBeTruthy();
    const after = await api(srv, `/api/boards/${SEED_IDS.privateAi}`, { token });
    expect(after.status).toBe(401);
    expect(after.json.error.code).toBe("TOKEN_INVALID");
    expect(
      (
        await api(srv, `/api/projects/${SEED_IDS.privateProject}/contributions`, {
          token,
          body: { nodes: [{ type: "idea", title: "z" }] },
        })
      ).status,
    ).toBe(401);
  });

  it("limits agents to min(scopes, delegating role) and never lets them share", async () => {
    const P = SEED_IDS.privateProject;
    const ro = await api(srv, `/api/projects/${P}/tokens`, {
      user: "dana",
      body: { label: "ro", scopes: ["read"] },
    });
    const t = ro.json.token as string;
    const op = { ops: [{ op: "create", element: { type: "rectangle" } }] };
    const w = await api(srv, `/api/boards/${SEED_IDS.privateAi}/agent-ops`, { token: t, body: op });
    expect(w.status).toBe(403);
    expect(w.json.error.code).toBe("INSUFFICIENT_SCOPE");
    expect(
      (
        await api(srv, `/api/projects/${P}/contributions`, {
          token: t,
          body: { nodes: [{ type: "idea", title: "q" }] },
        })
      ).status,
    ).toBe(403);
    // Demoting the last owner is refused.
    const demote = await api(srv, `/api/projects/${P}/members/dana`, {
      user: "dana",
      method: "PUT",
      body: { role: "viewer" },
    });
    expect(demote.status).toBe(409);
    // If the delegating user is a viewer, the full-scope token loses AI-board write immediately.
    srv.store.getMember(P, "dana")!.role = "viewer";
    const w2 = await api(srv, `/api/boards/${SEED_IDS.privateAi}/agent-ops`, {
      token: SEED_TOKENS.private,
      body: op,
    });
    expect(w2.status).toBe(403);
    expect(
      (await api(srv, `/api/projects/${P}/graph`, { token: SEED_TOKENS.private })).status,
    ).toBe(200);
    srv.store.getMember(P, "dana")!.role = "owner";
    expect(
      (
        await api(srv, `/api/projects/${P}`, {
          token: SEED_TOKENS.private,
          method: "PATCH",
          body: { visibility: "public" },
        })
      ).status,
    ).toBe(403);
  });

  it("only owner/admin manage sharing; CSRF guard on cookie mutations", async () => {
    const P = SEED_IDS.privateProject;
    expect(
      (await api(srv, `/api/projects/${P}/tokens`, { user: "marco", body: { label: "x" } })).status,
    ).toBe(403);
    expect(
      (
        await api(srv, `/api/projects/${P}`, {
          user: "riya",
          method: "PATCH",
          body: { visibility: "public" },
        })
      ).status,
    ).toBe(403);
    expect(
      (await api(srv, `/api/projects/${P}`, { method: "PATCH", body: { visibility: "public" } }))
        .status,
    ).toBe(404);
    expect(
      (
        await api(srv, `/api/projects/${P}/tokens`, {
          user: "dana",
          body: { label: "x" },
          origin: "http://evil.example",
        })
      ).status,
    ).toBe(403);
    expect(
      (
        await api(srv, `/api/projects/${P}/tokens`, {
          user: "dana",
          body: { label: "x" },
          origin: null,
        })
      ).status,
    ).toBe(403);
    const pub = await api(srv, `/api/projects/${P}`, {
      user: "dana",
      method: "PATCH",
      body: { visibility: "public" },
    });
    expect(pub.json.project.visibility).toBe("public");
    expect((await api(srv, `/api/projects/${P}`)).status).toBe(200);
    await api(srv, `/api/projects/${P}`, {
      user: "dana",
      method: "PATCH",
      body: { visibility: "private" },
    });
    expect((await api(srv, `/api/projects/${P}`)).status).toBe(404);
  });

  it("fake login sets a cookie and /api/me reflects it", async () => {
    const res = await fetch(`${srv.base}/api/login`, {
      method: "POST",
      headers: { origin: srv.base, "content-type": "application/json" },
      body: JSON.stringify({ userId: "marco" }),
    });
    const cookie = res.headers.get("set-cookie") ?? "";
    expect(cookie).toMatch(/mvp_user=marco; HttpOnly; SameSite=Lax/);
    expect((await api(srv, "/api/me", { user: "marco" })).json.user.name).toBe("Marco");
    expect((await api(srv, "/api/me")).json.user).toBeNull();
    expect((await api(srv, "/api/users")).json.users.length).toBeGreaterThanOrEqual(3);
    const detail = await api(srv, `/api/projects/${SEED_IDS.privateProject}`, { user: "marco" });
    expect(detail.json).toMatchObject({ role: "editor", canEdit: true, canShare: false });
  });
});
