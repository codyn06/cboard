/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// #92: owner archives, restores and deletes a project in the web app; members see archived
// projects read-only; a stale project URL lands on an active project. Same stubbed Supabase
// issuer as auth.spec.ts (the browser's Supabase calls are answered by page.route).
import { test, expect, type Locator, type Page } from "@playwright/test";
import { randomBytes } from "node:crypto";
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
const database = `cboard_lifecycle_browser_${randomBytes(6).toString("hex")}`;
const ownerId = newId();
const editorId = newId();
const ownerEmail = "owner@example.com";
const editorEmail = "editor@example.com";
const ownerSubject = `sub-owner-${newId()}`;
const editorSubject = `sub-editor-${newId()}`;
const LAST_KEY = "cboard.lastProject";

const projects = {
  restore: { id: newId(), title: "Restore me" },
  remove: { id: newId(), title: "Remove me" },
  keyboard: { id: newId(), title: "Keyboard delete" },
  home: { id: newId(), title: "Home project" },
  other: { id: newId(), title: "Other project" },
  frozen: { id: newId(), title: "Frozen project" },
};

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
  await owner.query("INSERT INTO users(id,email) VALUES($1,$2),($3,$4)", [
    ownerId,
    ownerEmail,
    editorId,
    editorEmail,
  ]);
  for (const p of Object.values(projects)) {
    await owner.query("INSERT INTO projects VALUES($1,$2,'private',$3)", [p.id, p.title, ownerId]);
    await owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [p.id, ownerId]);
    await owner.query("INSERT INTO project_members VALUES($1,$2,'editor',NULL)", [p.id, editorId]);
  }
  // Archived through the real owner-only database function.
  await runtime.query("SELECT cboard_archive_project($1,$2)", [ownerId, projects.frozen.id]);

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
  const apiOrigin = `http://127.0.0.1:${String((api.address() as AddressInfo).port)}`;
  vite = await createVite({
    root: fileURLToPath(new URL("../../apps/web", import.meta.url)),
    configFile: false,
    logLevel: "warn",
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
          body: JSON.stringify({ error_code: "invalid_credentials", msg: "Invalid credentials" }),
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
    await route.fulfill({ status: path === "/auth/v1/logout" ? 204 : 404, body: "" });
  });
}

async function signIn(page: Page, email: string, subject: string) {
  await stubSupabase(page, { [email]: subject });
  await page.goto("/");
  await page.getByRole("button", { name: "Sign in" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Sign in" });
  await dialog.getByLabel("Email", { exact: true }).fill(email);
  await dialog.getByLabel("Password", { exact: true }).fill("correct horse");
  await dialog.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.locator(".app-account")).toContainText(email);
}

// Tab until the control has focus (the dialog now has more controls before the lifecycle rows).
const tabTo = async (page: Page, target: Locator) => {
  for (let i = 0; i < 12; i++) {
    if (await target.evaluate((el) => el === document.activeElement)) return;
    await page.keyboard.press("Tab");
  }
  await expect(target).toBeFocused();
};

const open = async (page: Page, id: string) => {
  await page.goto(`/projects/${id}/graph`);
};

test("the owner archives a project, sees it read-only under Archived, and restores it", async ({
  page,
}) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.restore.id);
  await expect(page.locator("#app-project")).toHaveValue(projects.restore.id);
  await page.getByRole("button", { name: "Project settings" }).click();
  const dialog = page.locator("dialog.app-lifecycle");
  // Delete is only offered for archived projects.
  await expect(dialog.getByRole("button", { name: "Delete…" })).toHaveCount(0);
  await dialog.getByRole("button", { name: "Archive…" }).click();
  await expect(dialog).toContainText("read-only");
  await dialog.getByRole("button", { name: "Archive project" }).click();
  await expect(dialog).toBeHidden();

  // The project stays open by direct link, read-only, and moves to the Archived group.
  const banner = page.getByRole("status").filter({ hasText: "This project is archived" });
  await expect(banner).toContainText("read-only");
  await expect(
    page.locator('#app-project optgroup[label="Archived"] option', {
      hasText: projects.restore.title,
    }),
  ).toHaveCount(1);
  await expect(
    page.locator("#app-project > option", { hasText: projects.restore.title }),
  ).toHaveCount(0);

  // Creation controls are replaced by a reason.
  await page.getByRole("button", { name: "Agent tokens" }).click();
  const tokens = page.getByRole("dialog", { name: /Agent tokens/ });
  await expect(tokens).toContainText("archived");
  await expect(tokens.getByRole("button", { name: "Create token" })).toHaveCount(0);
  await tokens.getByRole("button", { name: "Close" }).click();
  await page.getByRole("button", { name: "Share project" }).click();
  const share = page.getByRole("dialog", { name: /Share/ });
  await expect(share).toContainText("archived");
  await expect(share.getByRole("button", { name: "Invite" })).toHaveCount(0);
  await share.getByRole("button", { name: "Close" }).click();

  await banner.getByRole("button", { name: /Restore project/ }).click();
  await page
    .getByRole("dialog", { name: "Settings" })
    .getByRole("button", { name: "Restore", exact: true })
    .click();
  await expect(banner).toHaveCount(0);
  await expect(
    page.locator("#app-project > option", { hasText: projects.restore.title }),
  ).toHaveCount(1);
});

test("the owner archives then deletes a project by typing its exact name", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.remove.id);
  await page.getByRole("button", { name: "Project settings" }).click();
  let dialog = page.locator("dialog.app-lifecycle");
  await dialog.getByRole("button", { name: "Archive…" }).click();
  await dialog.getByRole("button", { name: "Archive project" }).click();
  await expect(dialog).toBeHidden();

  await page.getByRole("button", { name: "Project settings" }).click();
  dialog = page.locator("dialog.app-lifecycle");
  await dialog.getByRole("button", { name: "Delete…" }).click();
  for (const item of [
    "Graph nodes and edges",
    "Contributions",
    "Whiteboards",
    "Agent tokens",
    "Invitations",
  ])
    await expect(dialog.getByRole("listitem").filter({ hasText: item })).toBeVisible();
  const confirm = dialog.getByRole("button", { name: "Delete project permanently" });
  await expect(confirm).toBeDisabled();
  await dialog.getByLabel(/Type .* to confirm/).fill("remove me");
  await expect(confirm).toBeDisabled();
  await dialog.getByLabel(/Type .* to confirm/).fill(projects.remove.title);
  await expect(confirm).toBeEnabled();
  expect((await confirm.boundingBox())?.height).toBeGreaterThanOrEqual(44);
  await confirm.click();
  await expect(dialog).toBeHidden();

  // Gone: the URL moved to an active project and the deleted one is not listed.
  await expect(page).not.toHaveURL(new RegExp(projects.remove.id));
  await expect(page).toHaveURL(/\/projects\/[^/]+\/graph/);
  await expect(page.locator("#app-project option", { hasText: projects.remove.title })).toHaveCount(
    0,
  );
});

test("a keyboard alone archives and deletes through the dialogs", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.keyboard.id);
  const settings = page.getByRole("button", { name: "Project settings" });
  await settings.focus();
  await page.keyboard.press("Enter");
  const dialog = page.locator("dialog.app-lifecycle");
  // Focus lands inside the dialog, on its first action.
  await expect(dialog.getByRole("button", { name: "Rename project" })).toBeFocused();
  await tabTo(page, dialog.getByRole("button", { name: "Archive…" }));
  await page.keyboard.press("Enter");
  await expect(dialog.getByRole("button", { name: "Archive project" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  // Reopen only once the refreshed project state (archived) has landed: until then the settings
  // state is still open and the dialog would show the stale "Archive…" menu or swallow the key.
  await expect(
    page.getByRole("status").filter({ hasText: "This project is archived" }),
  ).toBeVisible();

  await settings.focus();
  await page.keyboard.press("Enter");
  await tabTo(page, dialog.getByRole("button", { name: "Restore", exact: true }));
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Delete…" })).toBeFocused();
  await page.keyboard.press("Enter");
  const name = dialog.getByLabel(/Type .* to confirm/);
  await expect(name).toBeFocused();
  await page.keyboard.type(projects.keyboard.title);
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Delete project permanently" })).toBeFocused();
  // Escape backs out without deleting.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("status").filter({ hasText: "archived" })).toBeVisible();

  await settings.focus();
  await page.keyboard.press("Enter");
  await tabTo(page, dialog.getByRole("button", { name: "Restore", exact: true }));
  await page.keyboard.press("Tab");
  await page.keyboard.press("Enter");
  await expect(name).toBeFocused();
  await page.keyboard.type(projects.keyboard.title);
  await page.keyboard.press("Tab");
  await expect(dialog.getByRole("button", { name: "Delete project permanently" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  await expect(page).not.toHaveURL(new RegExp(projects.keyboard.id));
});

test("a member who is not the owner sees no lifecycle controls", async ({ page }) => {
  await signIn(page, editorEmail, editorSubject);
  await open(page, projects.home.id);
  await expect(page.getByRole("heading", { level: 1, name: projects.home.title })).toBeVisible();
  await expect(page.getByRole("button", { name: "Project settings" })).toHaveCount(0);

  await open(page, projects.frozen.id);
  const banner = page.getByRole("status").filter({ hasText: "This project is archived" });
  await expect(banner).toContainText("Ask the project owner");
  await expect(banner.getByRole("button")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Project settings" })).toHaveCount(0);
  await expect(
    page.locator('#app-project optgroup[label="Archived"] option', {
      hasText: projects.frozen.title,
    }),
  ).toHaveCount(1);
});

// Seed before the next document loads: the open page rewrites LAST_KEY as projects refresh after
// sign-in, so a plain evaluate can be overwritten before the goto (flaky). Init scripts run in order.
const seedLastProject = (page: Page, id: string) =>
  page.addInitScript(
    ([key, value]) => {
      localStorage.setItem(key as string, value as string);
    },
    [LAST_KEY, id],
  );

test("a missing project URL lands on the last-used active project", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await seedLastProject(page, projects.other.id);
  await page.goto(`/projects/${newId()}/graph`);
  await expect(page).toHaveURL(new RegExp(`/projects/${projects.other.id}/graph`));
  // An archived last-used project is skipped.
  await seedLastProject(page, projects.frozen.id);
  await page.goto(`/projects/${newId()}/graph`);
  await expect(page).not.toHaveURL(new RegExp(projects.frozen.id));
  await expect(page).toHaveURL(/\/projects\/[^/]+\/graph/);
});
