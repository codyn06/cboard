import {
  createDecipheriv,
  createHash,
  createPublicKey,
  diffieHellman,
  generateKeyPairSync,
  hkdfSync,
  type KeyObject,
} from "node:crypto";
import { newId, type Uuid } from "@cboard/contracts";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { AccessService } from "../../packages/access/dist/index.js";
import { startApi, type RunningApi } from "./api-helpers.js";
import { seedProject } from "./board-helpers.js";
import { World } from "./harness.js";

// #131: browser device-flow login. The CLI starts a grant, a signed-in member approves it, and
// the CLI polls for the token, encrypted to its ephemeral X25519 key (scheme cboard-device-v1).
let w: World;
let api: RunningApi;
let access: AccessService;
const roomy = {
  startPerMinute: 1000,
  pollPerMinute: 1000,
  sessionPerMinute: 1000,
  perCodePerMinute: 1000,
};
beforeAll(async () => {
  w = await World.create();
  api = await startApi(w, { deviceLimits: roomy });
  access = new AccessService(w.db.pool);
});
afterAll(async () => {
  await api.close();
  await w.close();
});

interface Started {
  device_code: string;
  user_code: string;
  verification_uri: string;
  verification_uri_complete: string;
  expires_in: number;
  interval: number;
}

const login = (user: string) => api.login(user as Uuid);
const hashOf = (value: string) => createHash("sha256").update(value).digest("hex");

function clientKeys() {
  const { publicKey, privateKey } = generateKeyPairSync("x25519");
  return { privateKey, publicKey: publicKey.export({ format: "jwk" }).x ?? "" };
}

/** The CLI side of the documented scheme: base64url(ephPub[32] | iv[12] | ciphertext | tag[16]). */
function decrypt(privateKey: KeyObject, encrypted: string): string {
  const raw = Buffer.from(encrypted, "base64url");
  const ephemeral = createPublicKey({
    key: { kty: "OKP", crv: "X25519", x: raw.subarray(0, 32).toString("base64url") },
    format: "jwk",
  });
  const shared = diffieHellman({ privateKey, publicKey: ephemeral });
  const key = Buffer.from(hkdfSync("sha256", shared, Buffer.alloc(0), "cboard-device-v1", 32));
  const decipher = createDecipheriv("aes-256-gcm", key, raw.subarray(32, 44));
  decipher.setAAD(Buffer.from("cboard-device-v1"));
  decipher.setAuthTag(raw.subarray(raw.length - 16));
  return Buffer.concat([
    decipher.update(raw.subarray(44, raw.length - 16)),
    decipher.final(),
  ]).toString("utf8");
}

/** A CLI-like call: no Origin, no cookie. */
const cli = (path: string, body: unknown, target: RunningApi = api) =>
  target.request("POST", path, { body, headers: { origin: undefined } });

async function start(keys = clientKeys(), target: RunningApi = api) {
  const res = await cli("/v1/device/code", { client_public_key: keys.publicKey }, target);
  expect(res.status).toBe(200);
  return { ...(res.json as Started), keys };
}

/** Lets the next poll count as the first one (the interval check is time based). */
async function poll(deviceCode: string, target: RunningApi = api) {
  await w.owner.query("UPDATE device_grants SET last_polled_at = NULL WHERE device_code_hash=$1", [
    hashOf(deviceCode),
  ]);
  return cli("/v1/device/token", { device_code: deviceCode }, target);
}

const approve = (user: string, body: unknown) =>
  api.request("POST", "/v1/device/approve", { login: login(user), body });
const lookup = (user: string, code: string) =>
  api.request("POST", "/v1/device/lookup", { login: login(user), body: { user_code: code } });

async function member(
  roles: Record<string, "owner" | "editor" | "viewer" | "admin">,
): Promise<{ projectId: string; users: Record<string, string> }> {
  const f = await seedProject(w, "private", roles);
  for (const id of Object.values(f.users)) {
    await w.owner.query("INSERT INTO users(id,email) VALUES($1,$2) ON CONFLICT DO NOTHING", [
      id,
      `${id}@example.org`,
    ]);
  }
  return { projectId: f.projectId, users: f.users };
}

describe("device flow: start", () => {
  it("returns an RFC 8628 grant and stores only a hash of the device code", async () => {
    const grant = await start();
    expect(grant.user_code).toMatch(/^[A-HJ-NP-Z2-9]{4}-[A-HJ-NP-Z2-9]{4}$/);
    expect(grant.device_code).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(grant.verification_uri).toBe(`${api.origin}/device`);
    expect(grant.verification_uri_complete).toBe(`${api.origin}/device?code=${grant.user_code}`);
    expect(grant.expires_in).toBe(600);
    expect(grant.interval).toBe(5);
    const stored = await w.owner.query("SELECT * FROM device_grants WHERE user_code=$1", [
      grant.user_code.replace("-", ""),
    ]);
    expect(JSON.stringify(stored.rows[0])).not.toContain(grant.device_code);
    expect(stored.rows[0]).toMatchObject({
      device_code_hash: hashOf(grant.device_code),
      status: "pending",
    });
  });

  it("rejects a missing or malformed public key and non-JSON bodies", async () => {
    for (const body of [{}, { client_public_key: "short" }, { client_public_key: 5 }]) {
      expect((await cli("/v1/device/code", body)).status).toBe(400);
    }
    const text = await api.request("POST", "/v1/device/code", {
      rawBody: "x",
      headers: { origin: undefined, "content-type": "text/plain" },
    });
    expect(text.status).toBe(415);
  });
});

describe("device flow: poll states", () => {
  it("answers authorization_pending, then slow_down with a longer interval", async () => {
    const grant = await start();
    const first = await cli("/v1/device/token", { device_code: grant.device_code });
    expect(first.status).toBe(400);
    expect(first.json).toEqual({ error: "authorization_pending", interval: 5 });
    const second = await cli("/v1/device/token", { device_code: grant.device_code });
    expect(second.json).toEqual({ error: "slow_down", interval: 10 });
    expect(second.headers.get("retry-after")).toBe("10");
  });

  it("answers expired_token after the lifetime", async () => {
    const grant = await start();
    await w.owner.query(
      "UPDATE device_grants SET expires_at = now() - interval '1 second' WHERE device_code_hash=$1",
      [hashOf(grant.device_code)],
    );
    expect((await poll(grant.device_code)).json).toEqual({ error: "expired_token" });
  });

  it("answers invalid_grant for an unknown or malformed device code", async () => {
    expect((await poll("A".repeat(43))).json).toEqual({ error: "invalid_grant" });
    expect((await cli("/v1/device/token", { device_code: "x" })).json).toEqual({
      error: "invalid_grant",
    });
    expect((await cli("/v1/device/token", {})).json).toEqual({ error: "invalid_grant" });
  });

  it("answers access_denied after a denial, and approval is then refused", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const grant = await start();
    const denied = await api.request("POST", "/v1/device/deny", {
      login: login(owner),
      body: { user_code: grant.user_code },
    });
    expect(denied.status).toBe(200);
    expect((await poll(grant.device_code)).json).toEqual({ error: "access_denied" });
    const late = await approve(owner, { user_code: grant.user_code, project_id: f.projectId });
    expect(late.status).toBe(410);
  });
});

describe("device flow: approval", () => {
  it("delivers an encrypted working token once, with write scopes for an editor", async () => {
    const f = await member({ owner: "owner", editor: "editor" });
    const editor = f.users["editor"] ?? "";
    const grant = await start();

    const found = await lookup(editor, grant.user_code.toLowerCase());
    expect(found.status).toBe(200);
    expect(found.json).toMatchObject({ user_code: grant.user_code, status: "pending" });

    const res = await approve(editor, { user_code: grant.user_code, project_id: f.projectId });
    expect(res.status).toBe(200);
    expect(res.json).toMatchObject({
      project_id: f.projectId,
      scopes: ["graph:read", "graph:contribute", "graph:context"],
    });
    expect(res.text).not.toContain("cbp_");

    const delivered = await poll(grant.device_code);
    expect(delivered.status).toBe(200);
    const body = delivered.json as {
      encrypted_token: string;
      project_id: string;
      scopes: string[];
      expires_at: string;
    };
    expect(delivered.text).not.toContain("cbp_");
    const token = decrypt(grant.keys.privateKey, body.encrypted_token);
    expect(token).toMatch(/^cbp_[A-Za-z0-9_-]{43}$/);
    expect(body.project_id).toBe(f.projectId);
    const days = (Date.parse(body.expires_at) - Date.now()) / 86_400_000;
    expect(days).toBeGreaterThan(29);
    expect(days).toBeLessThan(31);

    // The token is a normal agent token: whoami and project access work.
    const principal = await access.authenticate(`Bearer ${token}`);
    expect(principal).toMatchObject({ kind: "agent", userId: editor });
    await expect(access.whoami(principal)).resolves.toMatchObject({
      project: { id: f.projectId },
      role: "editor",
      scopes: ["graph:read", "graph:contribute", "graph:context"],
      readOnly: false,
    });
    expect((await access.listProjects(principal)).map((p) => p.id)).toContain(f.projectId);

    // Delivered once; no plain-text secret rests in the database.
    expect((await poll(grant.device_code)).json).toEqual({ error: "invalid_grant" });
    const stored = await w.owner.query(
      "SELECT status, encrypted_token FROM device_grants WHERE device_code_hash=$1",
      [hashOf(grant.device_code)],
    );
    expect(stored.rows[0]).toEqual({ status: "consumed", encrypted_token: null });
  });

  it("keeps the ciphertext unreadable to any other key and never stores the secret", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const grant = await start();
    await approve(owner, { user_code: grant.user_code, project_id: f.projectId });
    const row = await w.owner.query<{ encrypted_token: string }>(
      "SELECT encrypted_token FROM device_grants WHERE device_code_hash=$1",
      [hashOf(grant.device_code)],
    );
    const encrypted = row.rows[0]?.encrypted_token ?? "";
    expect(encrypted).not.toContain("cbp_");
    expect(() => decrypt(clientKeys().privateKey, encrypted)).toThrow();
    const token = decrypt(grant.keys.privateKey, encrypted);
    const hashes = await w.owner.query("SELECT 1 FROM access_tokens WHERE token_hash=$1", [
      hashOf(token),
    ]);
    expect(hashes.rowCount).toBe(1);
    // The plain secret appears in no column of the grant row.
    const all = await w.owner.query("SELECT d::text AS t FROM device_grants d");
    expect(JSON.stringify(all.rows)).not.toContain(token);
  });

  it("gives a viewer a read-only token and refuses write scopes without consuming the grant", async () => {
    const f = await member({ owner: "owner", viewer: "viewer" });
    const viewer = f.users["viewer"] ?? "";
    const grant = await start();
    const refused = await approve(viewer, {
      user_code: grant.user_code,
      project_id: f.projectId,
      scopes: ["graph:read", "graph:contribute"],
    });
    expect(refused.status).toBe(403);
    expect((await lookup(viewer, grant.user_code)).json).toMatchObject({ status: "pending" });

    const ok = await approve(viewer, { user_code: grant.user_code, project_id: f.projectId });
    expect(ok.status).toBe(200);
    expect((ok.json as { scopes: string[] }).scopes).toEqual(["graph:read"]);
    const body = (await poll(grant.device_code)).json as { encrypted_token: string };
    const principal = await access.authenticate(
      `Bearer ${decrypt(grant.keys.privateKey, body.encrypted_token)}`,
    );
    await expect(access.whoami(principal)).resolves.toMatchObject({
      role: "viewer",
      readOnly: true,
    });
  });

  it("refuses a project the user is not a member of", async () => {
    const mine = await member({ owner: "owner" });
    const other = await member({ owner: "owner" });
    const grant = await start();
    const res = await approve(mine.users["owner"] ?? "", {
      user_code: grant.user_code,
      project_id: other.projectId,
    });
    expect(res.status).toBe(403);
  });

  it("issues exactly the chosen board scopes and refuses board:write to a viewer", async () => {
    const f = await member({ owner: "owner", viewer: "viewer" });
    const owner = f.users["owner"] ?? "";
    const viewer = f.users["viewer"] ?? "";
    const chosen = ["graph:read", "board:read", "board:write"];
    const grant = await start();
    const ok = await approve(owner, {
      user_code: grant.user_code,
      project_id: f.projectId,
      scopes: chosen,
    });
    expect(ok.status).toBe(200);
    expect((ok.json as { scopes: string[] }).scopes).toEqual(chosen);
    const body = (await poll(grant.device_code)).json as { scopes: string[] };
    expect(body.scopes).toEqual(chosen);

    const other = await start();
    const refused = await approve(viewer, {
      user_code: other.user_code,
      project_id: f.projectId,
      scopes: ["graph:read", "board:read", "board:write"],
    });
    expect(refused.status).toBe(403);
    const unknown = await approve(owner, {
      user_code: other.user_code,
      project_id: f.projectId,
      scopes: ["board:delete"],
    });
    expect(unknown.status).toBe(400);
    const readOnly = await approve(viewer, {
      user_code: other.user_code,
      project_id: f.projectId,
      scopes: ["graph:read", "board:read"],
    });
    expect(readOnly.status).toBe(200);
  });

  it("validates lifetime, scopes and project id", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const grant = await start();
    for (const extra of [
      { days: 0 },
      { days: 91 },
      { scopes: ["admin"] },
      { scopes: [] },
      { label: "" },
    ]) {
      const res = await approve(owner, {
        user_code: grant.user_code,
        project_id: f.projectId,
        ...extra,
      });
      expect(res.status).toBe(400);
    }
    expect((await approve(owner, { user_code: grant.user_code })).status).toBe(400);
    const ok = await approve(owner, {
      user_code: grant.user_code,
      project_id: f.projectId,
      days: 7,
    });
    expect(ok.status).toBe(200);
  });

  it("reports the 25-token cap and leaves the grant pending", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    for (let i = 0; i < 25; i += 1) {
      const issued = await api.request("POST", `/v1/projects/${f.projectId}/tokens`, {
        login: login(owner),
        body: { label: `t${String(i)}`, scopes: ["graph:read"] },
      });
      expect(issued.status).toBe(201);
    }
    const grant = await start();
    const res = await approve(owner, { user_code: grant.user_code, project_id: f.projectId });
    expect(res.status).toBe(409);
    expect(res.text).toContain("revoke a token in Agent tokens");
    expect((await lookup(owner, grant.user_code)).json).toMatchObject({ status: "pending" });
  });

  it("reports an expired code on lookup and refuses approval", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const grant = await start();
    await w.owner.query(
      "UPDATE device_grants SET expires_at = now() - interval '1 second' WHERE device_code_hash=$1",
      [hashOf(grant.device_code)],
    );
    expect((await lookup(owner, grant.user_code)).json).toMatchObject({ status: "expired" });
    expect(
      (await approve(owner, { user_code: grant.user_code, project_id: f.projectId })).status,
    ).toBe(410);
  });
});

describe("device flow: projects", () => {
  it("lists the user's projects with roles and creates a private project", async () => {
    const f = await member({ owner: "owner", viewer: "viewer" });
    const viewer = f.users["viewer"] ?? "";
    const listed = await api.request("GET", "/v1/device/projects", { login: login(viewer) });
    expect(listed.status).toBe(200);
    expect((listed.json as { projects: unknown[] }).projects).toEqual([
      expect.objectContaining({ id: f.projectId, role: "viewer" }),
    ]);

    const created = await api.request("POST", "/v1/device/projects", {
      login: login(viewer),
      body: { title: "Brand new repo" },
    });
    expect(created.status).toBe(201);
    const project = created.json as { id: string; visibility: string };
    expect(project.visibility).toBe("private");
    const after = await api.request("GET", "/v1/device/projects", { login: login(viewer) });
    expect((after.json as { projects: { id: string; role: string }[] }).projects).toContainEqual(
      expect.objectContaining({ id: project.id, role: "owner" }),
    );

    // The new project can be approved straight away, with write scopes as its owner.
    const grant = await start();
    const res = await approve(viewer, { user_code: grant.user_code, project_id: project.id });
    expect((res.json as { scopes: string[] }).scopes).toContain("graph:contribute");
  });

  it("validates the new project's title", async () => {
    const f = await member({ owner: "owner" });
    const res = await api.request("POST", "/v1/device/projects", {
      login: login(f.users["owner"] ?? ""),
      body: { title: "" },
    });
    expect(res.status).toBe(400);
  });
});

describe("device flow: session and CSRF protection", () => {
  it("requires a session on every session route", async () => {
    expect((await api.request("GET", "/v1/device/projects")).status).toBe(401);
    for (const path of ["lookup", "approve", "deny", "projects"]) {
      const res = await api.request("POST", `/v1/device/${path}`, { body: { user_code: "x" } });
      expect(res.status).toBe(401);
    }
  });

  it("rejects approve and deny without the CSRF token or from another origin", async () => {
    const f = await member({ owner: "owner" });
    const owner = login(f.users["owner"] ?? "");
    const grant = await start();
    const body = { user_code: grant.user_code, project_id: f.projectId };
    for (const path of ["approve", "deny"]) {
      const noCsrf = await api.request("POST", `/v1/device/${path}`, {
        login: owner,
        body,
        headers: { "x-cboard-csrf": undefined },
      });
      expect(noCsrf.status).toBe(403);
      const crossSite = await api.request("POST", `/v1/device/${path}`, {
        login: owner,
        body,
        headers: { origin: "https://evil.example" },
      });
      expect(crossSite.status).toBe(403);
    }
    expect((await lookup(f.users["owner"] ?? "", grant.user_code)).json).toMatchObject({
      status: "pending",
    });
  });

  it("does not let a bearer token reach the session routes", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const issued = await api.request("POST", `/v1/projects/${f.projectId}/tokens`, {
      login: login(owner),
      body: { label: "x", scopes: ["graph:read"] },
    });
    const token = (issued.json as { token: string }).token;
    const grant = await start();
    const res = await api.request("POST", "/v1/device/approve", {
      body: { user_code: grant.user_code, project_id: f.projectId },
      headers: { authorization: `Bearer ${token}` },
    });
    expect(res.status).toBe(401);
  });
});

describe("device flow: abuse limits", () => {
  it("locks a user out after a few wrong codes, even for a right code", async () => {
    const f = await member({ owner: "owner" });
    const guesser = f.users["owner"] ?? "";
    const grant = await start();
    for (let i = 0; i < 5; i += 1) {
      const miss = await lookup(guesser, `AAAA-AAA${"ABCDEFGH"[i] ?? "A"}`);
      expect(miss.status).toBe(404);
    }
    const locked = await lookup(guesser, grant.user_code);
    expect(locked.status).toBe(429);
    const approveLocked = await approve(guesser, {
      user_code: grant.user_code,
      project_id: f.projectId,
    });
    expect(approveLocked.status).toBe(429);
    // Another user is not affected.
    const other = await member({ owner: "owner" });
    expect((await lookup(other.users["owner"] ?? "", grant.user_code)).status).toBe(200);
  });

  it("counts malformed codes as wrong guesses", async () => {
    const guesser = newId();
    for (let i = 0; i < 5; i += 1) expect((await lookup(guesser, "nope")).status).toBe(404);
    expect((await lookup(guesser, "nope")).status).toBe(429);
  });

  it("limits start and poll per IP", async () => {
    const limited = await startApi(w, {
      deviceLimits: { startPerMinute: 3, pollPerMinute: 3 },
    });
    try {
      const keys = clientKeys();
      let grant: Started | undefined;
      for (let i = 0; i < 3; i += 1) grant = await start(keys, limited);
      const blocked = await cli("/v1/device/code", { client_public_key: keys.publicKey }, limited);
      expect(blocked.status).toBe(429);
      expect((blocked.json as { error: { code: string } }).error.code).toBe("RATE_LIMITED");
      const code = grant?.device_code ?? "";
      for (let i = 0; i < 3; i += 1) {
        expect((await cli("/v1/device/token", { device_code: code }, limited)).status).toBe(400);
      }
      const slow = await cli("/v1/device/token", { device_code: code }, limited);
      expect(slow.status).toBe(429);
      expect(Number(slow.headers.get("retry-after"))).toBeGreaterThan(0);
      expect(Number(blocked.headers.get("retry-after"))).toBeGreaterThan(0);
    } finally {
      await limited.close();
    }
  });

  it("limits attempts per user code", async () => {
    const f = await member({ owner: "owner" });
    const owner = f.users["owner"] ?? "";
    const limited = await startApi(w, {
      deviceLimits: { ...roomy, perCodePerMinute: 2 },
    });
    try {
      const grant = await start(clientKeys(), limited);
      const call = () =>
        limited.request("POST", "/v1/device/lookup", {
          login: limited.login(owner as Uuid),
          body: { user_code: grant.user_code },
        });
      expect((await call()).status).toBe(200);
      expect((await call()).status).toBe(200);
      expect((await call()).status).toBe(429);
    } finally {
      await limited.close();
    }
  });
});

describe("device flow: approved but never collected", () => {
  it("revokes the minted token when the grant expires before the CLI polls", async () => {
    const f = await member({ owner: "owner", editor: "editor" });
    const editor = f.users["editor"] ?? "";
    const grant = await start();
    expect(
      (await approve(editor, { user_code: grant.user_code, project_id: f.projectId })).status,
    ).toBe(200);
    const hash = hashOf(grant.device_code);
    await w.owner.query(
      "UPDATE device_grants SET expires_at = now() - interval '1 second' WHERE device_code_hash=$1",
      [hash],
    );
    expect((await poll(grant.device_code)).json).toEqual({ error: "expired_token" });
    const row = await w.owner.query(
      "SELECT t.revoked_at IS NOT NULL AS revoked, g.encrypted_token IS NULL AS cleared FROM device_grants g JOIN access_tokens t ON t.id = g.token_id WHERE g.device_code_hash=$1",
      [hash],
    );
    expect(row.rows[0]).toEqual({ revoked: true, cleared: true });
  });
});
