import { newId } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { seedProject } from "./board-helpers.js";
import { World } from "./harness.js";

// Migration 009: invite-only sign-in and member management, enforced by SECURITY DEFINER
// functions called as the runtime role.
let w: World;
beforeAll(async () => {
  w = await World.create();
});
afterAll(async () => {
  await w.close();
});

const rt = <T extends object>(sql: string, params: unknown[]) =>
  w.db.pool.query<T & Record<string, unknown>>(sql, params);
const signIn = async (subject: string, email: string) =>
  (
    await rt<{ id: string | null }>("SELECT cboard_sign_in('supabase',$1,$2,$3) AS id", [
      subject,
      email,
      newId(),
    ])
  ).rows[0]?.id ?? null;
const invite = (actor: string, project: string, email: string, role: string, ttl = "7 days") =>
  rt<{ id: string }>("SELECT cboard_invite($1,$2,$3,$4,$5::interval,$6) AS id", [
    actor,
    project,
    email,
    role,
    ttl,
    newId(),
  ]);
const roleOf = async (project: string, user: string) =>
  (
    await w.owner.query<{ role: string | null }>("SELECT cboard_member_role($1,$2) AS role", [
      project,
      user,
    ])
  ).rows[0]?.role ?? null;
const count = async (table: string) =>
  Number((await w.owner.query<{ n: string }>(`SELECT count(*) n FROM ${table}`)).rows[0]?.n);
const unique = () => `u${newId().slice(-12)}@example.com`;

describe("cboard_sign_in", () => {
  it("refuses an uninvited account and writes nothing", async () => {
    const users = await count("users");
    const ids = await count("auth_identities");
    expect(await signIn(`sub-${newId()}`, unique())).toBeNull();
    expect(await count("users")).toBe(users);
    expect(await count("auth_identities")).toBe(ids);
  });

  it("accepts an invitation: creates the user and grants the invited role", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const email = unique();
    await invite(f.users["owner"] ?? "", f.projectId, email.toUpperCase(), "editor");
    const user = await signIn(`sub-${newId()}`, email);
    expect(user).not.toBeNull();
    expect(await roleOf(f.projectId, user ?? "")).toBe("editor");
    const { rows } = await w.owner.query<{ accepted_by: string }>(
      "SELECT accepted_by FROM project_invitations WHERE email=$1",
      [email],
    );
    expect(rows).toEqual([{ accepted_by: user }]);
  });

  it("returns the same user for a known identity, without an invitation", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const email = unique();
    const subject = `sub-${newId()}`;
    await invite(f.users["owner"] ?? "", f.projectId, email, "viewer");
    const first = await signIn(subject, email);
    expect(await signIn(subject, email)).toBe(first);
  });

  it("refuses expired and revoked invitations", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const expired = unique();
    await invite(owner, f.projectId, expired, "viewer");
    await w.owner.query(
      "UPDATE project_invitations SET created_at = now() - interval '9 days', expires_at = now() - interval '1 day' WHERE email=$1",
      [expired],
    );
    expect(await signIn(`sub-${newId()}`, expired)).toBeNull();

    const revoked = unique();
    const { rows } = await invite(owner, f.projectId, revoked, "viewer");
    await rt("SELECT cboard_revoke_invitation($1,$2)", [owner, rows[0]?.id]);
    expect(await signIn(`sub-${newId()}`, revoked)).toBeNull();
  });

  it("links a pre-provisioned user by email, once per provider", async () => {
    const id = newId();
    const email = unique();
    await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [id, email]);
    expect(await signIn(`sub-${newId()}`, email)).toBe(id);
    // A second Supabase account with the same email is not merged into it.
    expect(await signIn(`sub-${newId()}`, email)).toBeNull();
  });

  it("accepts invitations for the stored email, not a new address the identity reports", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const first = unique();
    const other = unique();
    const subject = `sub-${newId()}`;
    await invite(owner, f.projectId, first, "viewer");
    const user = (await signIn(subject, first)) ?? "";
    const g = await seedProject(w, "private", { owner: "owner" });
    await invite(g.users["owner"] ?? "", g.projectId, other, "editor");
    // Same identity, now reporting another address: still the same user, and the invitation
    // for the other address stays open.
    expect(await signIn(subject, other)).toBe(user);
    expect(await roleOf(g.projectId, user)).toBeNull();
    const { rows } = await w.owner.query<{ accepted_at: Date | null }>(
      "SELECT accepted_at FROM project_invitations WHERE email=$1",
      [other],
    );
    expect(rows).toEqual([{ accepted_at: null }]);
  });

  it("serializes concurrent first sign-ins of one identity", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const email = unique();
    await invite(f.users["owner"] ?? "", f.projectId, email, "viewer");
    const subject = `sub-${newId()}`;
    const ids = await Promise.all(Array.from({ length: 4 }, () => signIn(subject, email)));
    expect(new Set(ids).size).toBe(1);
    expect(ids[0]).not.toBeNull();
  });

  it("re-adds a removed member who is invited again", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const email = unique();
    const subject = `sub-${newId()}`;
    await invite(owner, f.projectId, email, "viewer");
    const user = (await signIn(subject, email)) ?? "";
    await rt("SELECT cboard_remove_member($1,$2,$3)", [owner, f.projectId, user]);
    expect(await roleOf(f.projectId, user)).toBeNull();
    await invite(owner, f.projectId, email, "editor");
    await signIn(subject, email);
    expect(await roleOf(f.projectId, user)).toBe("editor");
  });
});

describe("cboard_invite / revoke / remove", () => {
  it("only owners and admins invite; only the owner invites an admin", async () => {
    const f = await seedProject(w, "private", {
      owner: "owner",
      admin: "admin",
      editor: "editor",
    });
    await expect(
      invite(f.users["editor"] ?? "", f.projectId, unique(), "viewer"),
    ).rejects.toMatchObject({
      code: "CB403",
    });
    await expect(invite(newId(), f.projectId, unique(), "viewer")).rejects.toMatchObject({
      code: "CB403",
    });
    await expect(
      invite(f.users["admin"] ?? "", f.projectId, unique(), "admin"),
    ).rejects.toMatchObject({
      code: "CB403",
    });
    await expect(
      invite(f.users["admin"] ?? "", f.projectId, unique(), "editor"),
    ).resolves.toBeDefined();
    await expect(
      invite(f.users["owner"] ?? "", f.projectId, unique(), "admin"),
    ).resolves.toBeDefined();
  });

  it("rejects bad roles, lifetimes and emails", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    for (const [email, role, ttl] of [
      [unique(), "owner", "7 days"],
      [unique(), "viewer", "10 minutes"],
      [unique(), "viewer", "60 days"],
      ["not-an-email", "viewer", "7 days"],
    ] as const) {
      await expect(invite(owner, f.projectId, email, role, ttl)).rejects.toMatchObject({
        code: "CB400",
      });
    }
  });

  it("refuses inviting an active member and replaces an open invitation", async () => {
    const f = await seedProject(w, "private", { owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const email = unique();
    await invite(owner, f.projectId, email, "viewer");
    await invite(owner, f.projectId, email, "editor");
    const { rows } = await w.owner.query<{ role: string }>(
      "SELECT role FROM project_invitations WHERE email=$1 AND revoked_at IS NULL",
      [email],
    );
    expect(rows).toEqual([{ role: "editor" }]);
    await signIn(`sub-${newId()}`, email);
    await expect(invite(owner, f.projectId, email, "viewer")).rejects.toMatchObject({
      code: "CB409",
    });
  });

  it("protects the owner and admins from removal by admins", async () => {
    const f = await seedProject(w, "private", {
      owner: "owner",
      admin: "admin",
      admin2: "admin",
      viewer: "viewer",
    });
    const remove = (actor: string, user: string) =>
      rt("SELECT cboard_remove_member($1,$2,$3)", [actor, f.projectId, user]);
    const u = f.users as Record<"owner" | "admin" | "admin2" | "viewer", string>;
    await expect(remove(u.admin, u.owner)).rejects.toMatchObject({ code: "CB403" });
    await expect(remove(u.owner, u.owner)).rejects.toMatchObject({ code: "CB403" });
    await expect(remove(u.admin, u.admin2)).rejects.toMatchObject({ code: "CB403" });
    await expect(remove(u.viewer, u.admin)).rejects.toMatchObject({ code: "CB403" });
    await remove(u.admin, u.viewer);
    expect(await roleOf(f.projectId, u.viewer)).toBeNull();
    await remove(u.owner, u.admin2);
    expect(await roleOf(f.projectId, u.admin2)).toBeNull();
  });

  it("gives the runtime role no direct writes to the new tables", async () => {
    await expect(
      rt("INSERT INTO users(id,email) VALUES($1,$2)", [newId(), unique()]),
    ).rejects.toMatchObject({ code: "42501" });
    await expect(rt("UPDATE project_invitations SET revoked_at = now()", [])).rejects.toMatchObject(
      {
        code: "42501",
      },
    );
    await expect(rt("UPDATE project_members SET removed_at = now()", [])).rejects.toMatchObject({
      code: "42501",
    });
  });
});
