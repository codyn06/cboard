/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// #132: terminal login approval at /device, with the same stubbed Supabase issuer as auth.spec.ts:
// the browser's calls to Supabase are answered by page.route, and the API verifies tokens
// signed by a local ES256 key (no network).
import { test, expect, type Page } from "@playwright/test";
import { generateKeyPairSync, randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { fileURLToPath } from "node:url";
import { createServer as createVite, type ViteDevServer } from "vite";
import pg from "pg";
import { SignJWT, createLocalJWKSet, exportJWK, generateKeyPair, type JWK } from "jose";
import { newId } from "@cboard/contracts";
import { Db, dropDatabaseAfterClose, migrate } from "@cboard/postgres";
import { createSupabaseVerifier } from "@cboard/api";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { webServerEnv, WEB_PORT } from "./web-server.js";

const STUB = "https://stub.supabase.test";
const ISSUER = `${STUB}/auth/v1`;
const web = `http://127.0.0.1:${String(WEB_PORT)}`;
const database = `cboard_device_browser_${randomBytes(6).toString("hex")}`;
const project = newId();
const ownerId = newId();
const ownerEmail = "owner@example.com";
const ownerSubject = `sub-owner-${newId()}`;
let apiOrigin = "";

let admin: pg.Pool, owner: pg.Pool, runtime: pg.Pool, api: Server, vite: ViteDevServer;
let signingKey: CryptoKey;

test.use({ baseURL: web });

test.beforeAll(async () => {
  const env = webServerEnv();
  const url = (base: string) => {
    const u = new URL(base);
    u.pathname = `/${database}`;
    return u.toString();
  };
  admin = new pg.Pool({ connectionString: env.admin, max: 1 });
  await admin.query(`CREATE DATABASE ${database} OWNER cboard_migrator`);
  await admin.query(`REVOKE ALL ON DATABASE ${database} FROM PUBLIC`);
  await admin.query(`GRANT CONNECT ON DATABASE ${database} TO cboard_runtime`);
  owner = new pg.Pool({ connectionString: url(env.owner), max: 2 });
  await migrate(owner);
  runtime = new pg.Pool({ connectionString: url(env.runtime), max: 8 });
  await owner.query("INSERT INTO projects VALUES($1,'Invite-only project','private',$2)", [
    project,
    ownerId,
  ]);
  await owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, ownerId]);
  // The owner is pre-provisioned (scripts/hosted/provision-user.js does this in production).
  await owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [ownerId, ownerEmail]);

  const pair = await generateKeyPair("ES256", { extractable: true });
  signingKey = pair.privateKey;
  const jwk: JWK = { ...(await exportJWK(pair.publicKey)), kid: "k1", alg: "ES256" };
  const secret = randomBytes(48);
  api = createServer({
    db: new Db(runtime),
    sessionSecret: secret,
    handler: createGraphHandler({ pool: runtime, sessionSecret: secret }),
    allowedOrigins: [web],
    auth: {
      verifier: createSupabaseVerifier({
        issuer: ISSUER,
        jwks: createLocalJWKSet({ keys: [jwk] }),
      }),
      publicConfig: { supabaseUrl: STUB, publishableKey: "sb_publishable_test", emailSignIn: true },
    },
  });
  await new Promise<void>((resolve) => api.listen(0, "127.0.0.1", resolve));
  apiOrigin = `http://127.0.0.1:${String((api.address() as AddressInfo).port)}`;
  vite = await createVite({
    root: fileURLToPath(new URL("../../apps/web", import.meta.url)),
    configFile: false,
    logLevel: "warn",
    // Pre-bundle the lazily imported auth library so Vite never reloads the page mid-test.
    optimizeDeps: { include: ["@supabase/supabase-js"] },
    server: {
      host: "127.0.0.1",
      port: WEB_PORT,
      strictPort: true,
      hmr: false,
      watch: null,
      proxy: { "/v1": apiOrigin },
    },
  });
  await vite.listen();
});

test.afterAll(async () => {
  await vite?.close();
  if (api) {
    api.closeAllConnections();
    await new Promise<void>((resolve) =>
      api.close(() => {
        resolve();
      }),
    );
  }
  await runtime?.end();
  await owner?.end();
  if (admin) {
    await dropDatabaseAfterClose(admin, database);
    await admin.end();
  }
});

/** Answers the browser's Supabase calls: a password grant returns a locally signed token. */
async function stubSupabase(page: Page, accounts: Record<string, string>) {
  await page.route(`${STUB}/**`, async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/auth/v1/token") {
      const body = request.postDataJSON() as { email: string; password: string };
      const subject = accounts[body.email];
      if (!subject || body.password !== "correct horse") {
        await route.fulfill({
          status: 400,
          contentType: "application/json",
          body: JSON.stringify({
            error_code: "invalid_credentials",
            msg: "Invalid login credentials",
          }),
        });
        return;
      }
      const accessToken = await new SignJWT({
        sub: subject,
        email: body.email,
        role: "authenticated",
      })
        .setProtectedHeader({ alg: "ES256", kid: "k1" })
        .setIssuer(ISSUER)
        .setAudience("authenticated")
        .setIssuedAt()
        .setExpirationTime("1h")
        .sign(signingKey);
      const now = Math.floor(Date.now() / 1000);
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          access_token: accessToken,
          token_type: "bearer",
          expires_in: 3600,
          expires_at: now + 3600,
          refresh_token: "refresh",
          user: {
            id: subject,
            aud: "authenticated",
            role: "authenticated",
            email: body.email,
            app_metadata: { provider: "email" },
            user_metadata: {},
            created_at: new Date().toISOString(),
          },
        }),
      });
      return;
    }
    if (path === "/auth/v1/logout") {
      await route.fulfill({ status: 204, body: "" });
      return;
    }
    await route.fulfill({ status: 404, body: "" });
  });
}

/** The CLI side: starts a grant without cookie or Origin and returns the user code. */
async function startGrant(): Promise<string> {
  const { publicKey } = generateKeyPairSync("x25519");
  const res = await fetch(`${apiOrigin}/v1/device/code`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ client_public_key: publicKey.export({ format: "jwk" }).x }),
  });
  expect(res.status).toBe(200);
  return ((await res.json()) as { user_code: string }).user_code;
}

const grant = async (code: string) =>
  (
    await owner.query<{ status: string; project_id: string | null; scopes: string[] | null }>(
      "SELECT status, project_id, scopes FROM device_grants WHERE user_code=$1",
      [code.replace("-", "")],
    )
  ).rows[0];

test("sign in on /device keeps the code, then approve for a project", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  const code = await startGrant();
  await page.goto(`/device?code=${code}`);
  await expect(page.getByText("Confirm this matches your terminal")).toBeVisible();
  await expect(page.getByText(code, { exact: true })).toBeVisible();
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();

  // The code is kept for a redirect sign-in (GitHub, Google, emailed link).
  const kept = await page.evaluate(() => localStorage.getItem("cboard.device.code"));
  expect(JSON.parse(kept ?? "null")).toMatchObject({ code });
  await expect(page.getByText(code, { exact: true })).toBeVisible();
  const projectPicker = page.getByRole("combobox", { name: "Project", exact: true });
  await expect(projectPicker.locator("option:checked")).toContainText(
    "Invite-only project (Owner)",
  );
  await expect(page.getByRole("checkbox", { name: /Submit graph contributions/ })).toBeChecked();
  await expect(page.getByRole("checkbox", { name: /Read boards/ })).toBeChecked();
  await expect(page.getByRole("checkbox", { name: /Edit the AI board/ })).toBeChecked();
  await expect(page.getByRole("combobox", { name: "Access expires after" })).toHaveValue("30");

  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByRole("status")).toContainText("You can close this tab");
  const row = await grant(code);
  expect(row?.status).toBe("approved");
  expect(row?.project_id).toBe(project);
  expect(row?.scopes).toEqual([
    "graph:read",
    "graph:contribute",
    "graph:context",
    "board:read",
    "board:write",
  ]);
  expect(await page.evaluate(() => localStorage.getItem("cboard.device.code"))).toBeNull();
});

test("signing in from a second tab still lets the first tab approve the pending code (#155)", async ({
  page,
  context,
}) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  const code = await startGrant();
  await page.goto(`/device?code=${code}`);
  await expect(page.getByText("Sign in to approve this request.")).toBeVisible();
  expect(
    JSON.parse((await page.evaluate(() => localStorage.getItem("cboard.device.code"))) ?? "null"),
  ).toMatchObject({ code });

  // A second tab signs in; the session cookie is shared by the browser context.
  const other = await context.newPage();
  await stubSupabase(other, { [ownerEmail]: ownerSubject });
  await other.goto("/device");
  await other.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await other.getByLabel("Password", { exact: true }).fill("correct horse");
  await other.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(other.getByLabel("Code from your terminal")).toBeVisible();
  await other.close();

  // Back in the first tab the pending code is still there and can be approved.
  await page.bringToFront();
  await page.evaluate(() => window.dispatchEvent(new Event("focus")));
  await expect(page.getByText(code, { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByRole("status")).toContainText("You can close this tab");
  expect((await grant(code))?.status).toBe("approved");
  expect(await page.evaluate(() => localStorage.getItem("cboard.device.code"))).toBeNull();
});

test("a sign-in finished in a new tab resumes the pending code there (#155)", async ({
  page,
  context,
}) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  const code = await startGrant();
  await page.goto(`/device?code=${code}`);
  await expect(page.getByText("Sign in to approve this request.")).toBeVisible();

  // The emailed-link tab: sign-in completes there and it lands on the same pending code.
  const other = await context.newPage();
  await stubSupabase(other, { [ownerEmail]: ownerSubject });
  await other.goto("/device");
  await other.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await other.getByLabel("Password", { exact: true }).fill("correct horse");
  await other.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(other.getByLabel("Code from your terminal")).toBeVisible();
  const resumed = await other.evaluate(() => {
    const raw = localStorage.getItem("cboard.device.code");
    return raw ? (JSON.parse(raw) as { code: string }).code : null;
  });
  expect(resumed).toBe(code);
  await other.goto(`/device?code=${resumed ?? ""}`);
  await other.getByRole("button", { name: "Approve" }).click();
  await expect(other.getByRole("status")).toContainText("You can close this tab");
  expect((await grant(code))?.status).toBe("approved");
});

test("a typed code, a new private project and Deny", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await page.goto("/device");
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();

  const entry = page.getByLabel("Code from your terminal");
  await entry.fill("nope");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("alert")).toContainText("8-character code");

  const code = await startGrant();
  await entry.fill(code.toLowerCase());
  await page.getByRole("button", { name: "Continue" }).click();
  await page
    .getByRole("combobox", { name: "Project", exact: true })
    .selectOption({ label: "Create a new project…" });
  await page.getByRole("textbox", { name: "Project name" }).fill("Device made project");
  await page.getByRole("combobox", { name: "Access expires after" }).selectOption("7");
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByRole("status")).toContainText("You can close this tab");
  const made = await owner.query<{ id: string; visibility: string }>(
    "SELECT id, visibility FROM projects WHERE title='Device made project'",
  );
  expect(made.rows[0]?.visibility).toBe("private");
  expect((await grant(code))?.project_id).toBe(made.rows[0]?.id);

  const second = await startGrant();
  await page.goto(`/device?code=${second}`);
  await page.getByRole("button", { name: "Deny" }).click();
  await expect(page.getByRole("status")).toContainText("denied");
  expect((await grant(second))?.status).toBe("denied");
});

test("an unknown code is explained", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await page.goto("/device?code=AAAA-BBBB");
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("alert")).toContainText("No sign-in request matches that code");
  await expect(page.getByRole("button", { name: "Approve" })).toHaveCount(0);
});
