/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// #34: OAuth consent at /oauth/consent, with the same stubbed Supabase issuer as auth.spec.ts:
// the browser's calls to Supabase are answered by page.route, and the API verifies tokens
// signed by a local ES256 key (no network).
import { test, expect, type Page } from "@playwright/test";
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { fileURLToPath } from "node:url";
import { createServer as createVite, type ViteDevServer } from "vite";
import pg from "pg";
import AxeBuilder from "@axe-core/playwright";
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
const database = `cboard_oauth_browser_${randomBytes(6).toString("hex")}`;
const project = newId();
const ownerId = newId();
const ownerEmail = "owner@example.com";
const ownerSubject = `sub-owner-${newId()}`;
let apiOrigin = "";
const AUTH_ID = "auth-request-0001";
const CLIENT_ID = "c6c5a0f0-0000-4000-8000-000000000002";
const REDIRECT = "https://agent.example.com/callback";
let oauthCalls: string[] = [];
let failApprove = false;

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
    oauth: true,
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
    // The Supabase OAuth server: what the consent page asks and tells it.
    if (path === `/auth/v1/oauth/authorizations/${AUTH_ID}`) {
      oauthCalls.push("details");
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          authorization_id: AUTH_ID,
          redirect_uri: REDIRECT,
          client: {
            id: CLIENT_ID,
            name: "Stub Agent",
            uri: "https://agent.example.com",
            logo_uri: "",
          },
          user: { id: "u", email: ownerEmail },
          scope: "openid",
        }),
      });
      return;
    }
    if (path === `/auth/v1/oauth/authorizations/${AUTH_ID}/consent`) {
      const decision = (request.postDataJSON() as { action: string }).action;
      oauthCalls.push(decision);
      if (decision === "approve" && failApprove) {
        await route.fulfill({
          status: 500,
          contentType: "application/json",
          body: JSON.stringify({ msg: "approve failed" }),
        });
        return;
      }
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          redirect_url:
            decision === "approve"
              ? `${REDIRECT}?code=abc&state=xyz`
              : `${REDIRECT}?error=access_denied`,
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

/** The browser leaves for the client's callback; answer it so the test can read the address. */
async function stubClient(page: Page) {
  await page.route("https://agent.example.com/**", (route) =>
    route.fulfill({ status: 200, contentType: "text/html", body: "<title>agent</title>client" }),
  );
}

const connections = async () =>
  (
    await owner.query<{
      client_id: string;
      scopes: string[];
      project_id: string;
      revoked: boolean;
    }>(
      `SELECT o.client_id, g.scopes, g.project_id, g.revoked_at IS NOT NULL AS revoked
         FROM oauth_grants o JOIN agent_grants g ON g.id = o.agent_grant_id ORDER BY o.created_at`,
    )
  ).rows;

test.beforeEach(() => {
  failApprove = false;
  oauthCalls = [];
});

test("sign in, choose a project and scopes, approve, and return to the app", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await stubClient(page);
  await page.goto(`/oauth/consent?authorization_id=${AUTH_ID}`);
  await expect(page.getByRole("heading", { name: "Sign in to cboard" })).toBeVisible();
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();

  await expect(page.getByText("Stub Agent", { exact: true })).toBeVisible();
  await expect(page.getByText(REDIRECT)).toBeVisible();
  await expect(page.getByText(CLIENT_ID, { exact: true })).toBeVisible();
  await expect(page.getByLabel("Project it can use")).toContainText("Invite-only project (Owner)");
  const read = page.getByRole("checkbox", { name: /Read the project graph/ });
  await expect(read).toBeChecked();
  await expect(read).toBeDisabled();
  await expect(
    page.getByRole("checkbox", { name: /Submit graph contributions/ }),
  ).not.toBeChecked();
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.waitForTimeout(500); // colour transitions finish first, as in theme.spec.ts
    const results = await new AxeBuilder({ page }).analyze();
    expect(
      results.violations.filter((v) => v.impact === "serious" || v.impact === "critical"),
      scheme,
    ).toEqual([]);
  }
  await page.getByRole("checkbox", { name: /Submit graph contributions/ }).check();
  await page.getByRole("button", { name: "Approve" }).click();

  await page.waitForURL(/agent\.example\.com\/callback\?code=abc&state=xyz/);
  expect(oauthCalls).toEqual(["details", "approve"]);
  expect(await connections()).toEqual([
    {
      client_id: CLIENT_ID,
      scopes: ["graph:read", "graph:contribute"],
      project_id: project,
      revoked: false,
    },
  ]);
  // The Supabase session was only for this page.
  const stored = await page.evaluate(() =>
    Object.keys(localStorage).filter((k) => k.includes("auth-token") && !k.includes("verifier")),
  );
  expect(stored).toEqual([]);
});

test("deny tells the OAuth server and stores nothing", async ({ page }) => {
  const before = (await connections()).length;
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await stubClient(page);
  await page.goto(`/oauth/consent?authorization_id=${AUTH_ID}`);
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.getByRole("button", { name: "Deny" }).click();
  await page.waitForURL(/agent\.example\.com\/callback\?error=access_denied/);
  expect(oauthCalls).toEqual(["details", "deny"]);
  expect((await connections()).length).toBe(before);
});

test("a link without a request id is refused", async ({ page }) => {
  await stubSupabase(page, {});
  await page.goto("/oauth/consent");
  await expect(page.getByRole("alert")).toContainText("missing its request");
});

test("the connection is listed beside Agent tokens and revoking it works", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await page.goto("/");
  await page.getByRole("button", { name: "Sign in" }).first().click();
  const signin = page.getByRole("dialog", { name: "Sign in" });
  await signin.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await signin.getByLabel("Password", { exact: true }).fill("correct horse");
  await signin.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.locator(".app-account")).toContainText(ownerEmail);
  await page.goto(`/projects/${project}/graph`);
  await page.getByRole("button", { name: "Agent tokens" }).click();
  const dialog = page.getByRole("dialog", { name: /Agent tokens/ });
  const item = dialog.getByRole("listitem").filter({ hasText: "Stub Agent" });
  await expect(item).toContainText("graph:read, graph:contribute");
  page.once("dialog", (confirm) => void confirm.accept());
  await item.getByRole("button", { name: "Revoke" }).click();
  await expect(item).toContainText("revoked");
  expect((await connections())[0]?.revoked).toBe(true);
});
test("a failed approval at the OAuth server revokes the grant just stored", async ({ page }) => {
  failApprove = true;
  const before = (await connections()).length;
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await stubClient(page);
  await page.goto(`/oauth/consent?authorization_id=${AUTH_ID}`);
  await page.getByLabel("Email", { exact: true }).fill(ownerEmail);
  await page.getByLabel("Password", { exact: true }).fill("correct horse");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await page.getByRole("button", { name: "Approve" }).click();
  await expect(page.getByRole("alert")).toBeVisible();
  const after = await connections();
  expect(after.length).toBe(before + 1);
  expect(after[after.length - 1]?.revoked).toBe(true);
});
