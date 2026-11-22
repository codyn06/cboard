/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// #29: Supabase sign-in through the real web app and API, with a stubbed Supabase issuer:
// the browser's calls to Supabase are answered by page.route, and the API verifies tokens
// signed by a local ES256 key (no network).
import { test, expect, type Page } from "@playwright/test";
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
const database = `cboard_auth_browser_${randomBytes(6).toString("hex")}`;
const project = newId();
const ownerId = newId();
const ownerEmail = "owner@example.com";
const ownerSubject = `sub-owner-${newId()}`;
const invitedEmail = "invited@example.com";
const provisioned: string[] = [];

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
  await runtime.query("SELECT cboard_invite($1,$2,$3,'editor','7 days',$4)", [
    ownerId,
    project,
    invitedEmail,
    newId(),
  ]);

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
      accountProvisioner: {
        ensureAccount: (email) => {
          provisioned.push(email);
          return Promise.resolve("created");
        },
      },
    },
  });
  await new Promise<void>((resolve) => api.listen(0, "127.0.0.1", resolve));
  const apiOrigin = `http://127.0.0.1:${String((api.address() as AddressInfo).port)}`;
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

async function signIn(page: Page, email: string) {
  await page.goto("/");
  await page.getByRole("button", { name: "Sign in" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Sign in" });
  await expect(dialog.getByRole("heading", { name: "Sign in to cboard" })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Continue with GitHub" })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Continue with Google" })).toBeVisible();
  await dialog.getByLabel("Email", { exact: true }).fill(email);
  await dialog.getByLabel("Password", { exact: true }).fill("correct horse");
  await dialog.getByRole("button", { name: "Sign in", exact: true }).click();
  return dialog;
}

test("an uninvited account is told it has not been invited and stays signed out", async ({
  page,
}) => {
  await stubSupabase(page, { "stranger@example.com": `sub-${newId()}` });
  const dialog = await signIn(page, "stranger@example.com");
  await expect(dialog.getByRole("alert")).toContainText("has not been invited");
  const cookies = await page.context().cookies();
  expect(cookies.some((c) => c.name === "cboard_session")).toBe(false);
});

test("an invited account signs in and sees the project with its role", async ({ page }) => {
  await stubSupabase(page, { [invitedEmail]: `sub-${newId()}` });
  await signIn(page, invitedEmail);
  await expect(page.getByRole("dialog", { name: "Sign in" })).toBeHidden();
  await expect(page.locator(".app-account")).toContainText(invitedEmail);
  await expect(page.getByLabel("Project", { exact: true })).toContainText("Invite-only project");
  const cookie = (await page.context().cookies()).find((c) => c.name === "cboard_session");
  expect(cookie?.httpOnly).toBe(true);
  // The browser keeps no Supabase session after the exchange.
  const stored = await page.evaluate(() =>
    Object.keys(localStorage).filter((k) => k.includes("auth-token") && !k.includes("verifier")),
  );
  expect(stored).toEqual([]);
});

test("the owner invites someone, who is told how to sign in (no link is shown)", async ({
  page,
}) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await signIn(page, ownerEmail);
  await expect(page.locator(".app-account")).toContainText(ownerEmail);
  await page.goto(`/projects/${project}/graph`);
  await page.getByRole("button", { name: "Share project" }).click();
  const dialog = page.getByRole("dialog", { name: /Share/ });
  await expect(dialog.getByText(ownerEmail)).toBeVisible();
  await dialog.getByLabel("Email", { exact: true }).fill("new.person@example.com");
  await dialog.getByRole("combobox", { name: /^Role/ }).selectOption("viewer");
  await dialog.getByRole("button", { name: "Invite" }).click();
  await expect(dialog).toContainText(
    "Tell new.person@example.com to open cboard and choose Continue with GitHub",
  );
  await expect(dialog.getByRole("textbox", { name: /link/i })).toHaveCount(0);
  expect(provisioned).toContain("new.person@example.com");
  await expect(dialog.getByRole("status")).toContainText(
    "Invitation for new.person@example.com created",
  );
  await expect(
    dialog.getByRole("listitem").filter({ hasText: "new.person@example.com" }),
  ).toContainText("Viewer");
});

test("the owner changes a role in place and copies the invite message (#138)", async ({
  page,
  context,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await signIn(page, ownerEmail);
  await expect(page.locator(".app-account")).toContainText(ownerEmail);
  await page.goto(`/projects/${project}/graph`);
  await page.getByRole("button", { name: "Share project" }).click();
  const dialog = page.getByRole("dialog", { name: /Share/ });
  const email = "role.change@example.com";
  await dialog.getByLabel("Email", { exact: true }).fill(email);
  await dialog.getByRole("combobox", { name: /^Role/ }).selectOption("viewer");
  await dialog.getByRole("button", { name: "Invite" }).click();

  const message = dialog.getByRole("textbox", { name: "Invite message" });
  await expect(message).toHaveValue(new RegExp(`as Viewer.*${email}`, "s"));
  await expect(message).toHaveValue(/http:\/\/127\.0\.0\.1:\d+\/projects\//);
  await dialog.getByRole("button", { name: "Copy" }).click();
  await expect(dialog.getByRole("status")).toContainText("Invite message copied");
  // The OS clipboard may turn \n into \r\n.
  const copied = await page.evaluate(() => navigator.clipboard.readText());
  expect(copied.replace(/\r\n/g, "\n")).toBe(await message.inputValue());

  // The invitee signs in, then the owner changes the role in place (no remove and re-invite).
  const invitee = await owner.query<{ id: string }>(
    "INSERT INTO users(id,email) VALUES($1,$2) RETURNING id",
    [newId(), email],
  );
  await owner.query(
    "INSERT INTO project_members VALUES($1,$2,'viewer',NULL) ON CONFLICT DO NOTHING",
    [project, invitee.rows[0]?.id],
  );
  await dialog.getByRole("button", { name: "Close" }).click();
  await page.getByRole("button", { name: "Share project" }).click();
  const select = dialog.getByRole("combobox", { name: `Change role of ${email}` });
  await expect(select).toHaveValue("viewer");
  await expect(dialog.getByRole("combobox", { name: `Change role of ${ownerEmail}` })).toHaveCount(
    0,
  );
  await select.selectOption("editor");
  await expect(dialog.getByRole("status")).toContainText(`${email} is now Editor`);
  await expect(select).toHaveValue("editor");
  const stored = await owner.query<{ role: string }>(
    "SELECT role FROM project_members WHERE project_id=$1 AND user_id=$2",
    [project, invitee.rows[0]?.id],
  );
  expect(stored.rows).toEqual([{ role: "editor" }]);
});

test("a member creates an agent token, sees it once, and revokes it (#33)", async ({ page }) => {
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await signIn(page, ownerEmail);
  await expect(page.locator(".app-account")).toContainText(ownerEmail);
  await page.goto(`/projects/${project}/graph`);
  await page.getByRole("button", { name: "Agent tokens" }).click();
  const dialog = page.getByRole("dialog", { name: /Agent tokens/ });
  await dialog.getByLabel("Name", { exact: true }).fill("browser test agent");
  await dialog.getByRole("checkbox", { name: /Submit graph contributions/ }).check();
  await dialog.getByRole("button", { name: "Create token" }).click();
  const secret = dialog.getByRole("textbox", { name: "New token" });
  await expect(secret).toHaveValue(/^cbp_[A-Za-z0-9_-]{43}$/);
  await expect(dialog.getByRole("status")).toContainText("it is not shown again");
  const item = dialog.getByRole("listitem").filter({ hasText: "browser test agent" });
  await expect(item).toContainText("graph:read, graph:contribute");
  await expect(item).toContainText("active");

  // Shown once: reopening the dialog lists the token without its secret.
  await dialog.getByRole("button", { name: "Close" }).click();
  await page.getByRole("button", { name: "Agent tokens" }).click();
  await expect(dialog.getByRole("textbox", { name: "New token" })).toHaveCount(0);

  page.once("dialog", (confirm) => void confirm.accept());
  await item.getByRole("button", { name: "Revoke" }).click();
  await expect(item).toContainText("revoked");
  await expect(item.getByRole("button", { name: "Revoke" })).toHaveCount(0);
});

test("a member creates a project, opens its boards and issues a token there (#77)", async ({
  page,
}) => {
  // A distinct board name in the seeded project, so the board list shows which project is open.
  await owner.query(
    "UPDATE whiteboards SET name='Seeded project board' WHERE project_id=$1 AND surface='human'",
    [project],
  );
  await stubSupabase(page, { [ownerEmail]: ownerSubject });
  await signIn(page, ownerEmail);
  await expect(page.locator(".app-account")).toContainText(ownerEmail);
  await page.goto(`/projects/${project}/graph`);
  const picker = page.getByLabel("Project", { exact: true });
  const boardList = page.getByRole("navigation", { name: "Boards" });
  await expect(picker).toContainText("Invite-only project");

  await page.getByRole("button", { name: "New project" }).click();
  const dialog = page.getByRole("dialog", { name: "New project" });
  await expect(dialog.getByRole("textbox", { name: "Project name" })).toBeFocused();
  await expect(dialog.getByRole("radio", { name: /Private/ })).toBeChecked();
  await dialog.getByRole("textbox", { name: "Project name" }).fill("Browser created project");
  await dialog.getByRole("textbox", { name: "Project name" }).press("Enter");

  await expect(page).toHaveURL(/\/projects\/[0-9a-f-]{36}\/boards/);
  const created = /\/projects\/([0-9a-f-]{36})\//.exec(page.url())?.[1] ?? "";
  expect(created).not.toBe(project);
  await expect(dialog).toBeHidden();
  await expect(picker.locator("option:checked")).toHaveText("Browser created project");
  await expect(page.getByRole("heading", { level: 1 })).toContainText("Browser created project");
  await expect(boardList.getByRole("link").first()).toBeVisible();
  await expect(boardList).not.toContainText("Seeded project board");

  // The project exists with its default boards and the creator as owner.
  const rows = await owner.query<{ visibility: string; owner_id: string; boards: string }>(
    `SELECT p.visibility, p.owner_id,
            (SELECT count(*) FROM whiteboards w WHERE w.project_id = p.id)::text AS boards
       FROM projects p WHERE p.id = $1`,
    [created],
  );
  expect(rows.rows[0]).toEqual({ visibility: "private", owner_id: ownerId, boards: "2" });

  // Tokens are scoped to the new project.
  await page.getByRole("button", { name: "Agent tokens" }).click();
  const tokens = page.getByRole("dialog", { name: /Agent tokens/ });
  await expect(tokens).toContainText("Browser created project");
  await tokens.getByLabel("Name", { exact: true }).fill("new project agent");
  await tokens.getByRole("button", { name: "Create token" }).click();
  await expect(tokens.getByRole("textbox", { name: "New token" })).toHaveValue(
    /^cbp_[A-Za-z0-9_-]{43}$/,
  );
  await tokens.getByRole("button", { name: "Close" }).click();

  // Switching back shows the seeded project.
  await picker.selectOption(project);
  await expect(page).toHaveURL(new RegExp(`/projects/${project}/boards`));
  await expect(page.getByRole("heading", { level: 1 })).toContainText("Invite-only project");
  await expect(boardList).toContainText("Seeded project board");
});
