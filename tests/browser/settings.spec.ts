/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// Settings dialog: theme, display name, project rename and visibility. Same stubbed Supabase
// issuer as lifecycle.spec.ts.
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { mkdirSync } from "node:fs";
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
const database = `cboard_settings_browser_${randomBytes(6).toString("hex")}`;
const ownerId = newId();
const adminId = newId();
const editorId = newId();
const ownerEmail = "owner@example.com";
const adminEmail = "admin@example.com";
const editorEmail = "editor@example.com";
const ownerSubject = `sub-owner-${newId()}`;
const adminSubject = `sub-admin-${newId()}`;
const editorSubject = `sub-editor-${newId()}`;
const shots = fileURLToPath(new URL("../../test-results/settings/", import.meta.url));

const projects = {
  ownerRename: { id: newId(), title: "Owner rename" },
  adminRename: { id: newId(), title: "Admin rename" },
  readonly: { id: newId(), title: "Read only name" },
  visibility: { id: newId(), title: "Visibility project" },
  frozen: { id: newId(), title: "Frozen project" },
  shots: { id: newId(), title: "Screenshot project" },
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
  await owner.query("INSERT INTO users(id,email) VALUES($1,$2),($3,$4),($5,$6)", [
    ownerId,
    ownerEmail,
    adminId,
    adminEmail,
    editorId,
    editorEmail,
  ]);
  for (const p of Object.values(projects)) {
    await owner.query("INSERT INTO projects VALUES($1,$2,'private',$3)", [p.id, p.title, ownerId]);
    await owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [p.id, ownerId]);
    await owner.query("INSERT INTO project_members VALUES($1,$2,'admin',NULL)", [p.id, adminId]);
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

const open = async (page: Page, id: string) => {
  await page.goto(`/projects/${id}/graph`);
};
const settings = (page: Page) => page.getByRole("dialog", { name: "Settings" });
const openSettings = async (page: Page) => {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await expect(settings(page)).toBeVisible();
};

test("the theme choice applies, persists across reload and works for guests", async ({ page }) => {
  await page.goto("/");
  await openSettings(page);
  const group = settings(page).getByRole("radiogroup", { name: "Theme" });
  await expect(group.getByRole("radio", { name: "Match system" })).toBeChecked();
  await group.getByRole("radio", { name: "Dark" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  expect(await page.evaluate(() => localStorage.getItem("cboard.theme"))).toBe("dark");
  // Arrow keys move and select.
  await group.getByRole("radio", { name: "Dark" }).focus();
  await page.keyboard.press("ArrowLeft");
  await expect(group.getByRole("radio", { name: "Light" })).toBeChecked();
  await expect(group.getByRole("radio", { name: "Light" })).toBeFocused();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  await page.keyboard.press("ArrowRight");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  // A guest has no display name field.
  await expect(settings(page).getByLabel("Display name")).toHaveCount(0);
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await openSettings(page);
  await expect(settings(page).getByRole("radio", { name: "Dark" })).toBeChecked();
});

test("Settings is reachable from the command palette", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "cboard" })).toBeVisible();
  await page.keyboard.press("Control+/");
  await page.getByRole("combobox", { name: /Search views/ }).fill("settings");
  await page.keyboard.press("Enter");
  await expect(settings(page)).toBeVisible();
});

test("the owner renames the project and the shell updates without a reload", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.ownerRename.id);
  await openSettings(page);
  const dialog = settings(page);
  await dialog.getByRole("button", { name: "Rename project" }).click();
  const field = dialog.getByRole("textbox", { name: "Name", exact: true });
  await field.fill("   ");
  await expect(dialog.getByRole("button", { name: "Save project name" })).toBeDisabled();
  // Escape cancels the edit, not the dialog.
  await field.fill("Discarded");
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("textbox", { name: "Name", exact: true })).toHaveCount(0);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(projects.ownerRename.title);

  await dialog.getByRole("button", { name: "Rename project" }).click();
  await dialog.getByRole("textbox", { name: "Name", exact: true }).fill("  Renamed by owner  ");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Renamed by owner");
  await expect(page.locator("#app-project option:checked")).toHaveText("Renamed by owner");
  await expect(dialog).toContainText("Name saved.");
});

test("an admin renames the project but cannot change visibility", async ({ page }) => {
  await signIn(page, adminEmail, adminSubject);
  await open(page, projects.adminRename.id);
  await openSettings(page);
  const dialog = settings(page);
  await expect(dialog.getByRole("switch")).toHaveCount(0);
  await expect(dialog).toContainText("Only the project owner can change visibility");
  await dialog.getByRole("button", { name: "Rename project" }).click();
  await dialog.getByRole("textbox", { name: "Name", exact: true }).fill("Renamed by admin");
  await dialog.getByRole("button", { name: "Save project name" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Renamed by admin");
  // No lifecycle controls for an admin.
  await expect(dialog.getByRole("button", { name: "Archive…" })).toHaveCount(0);
});

test("an editor sees the name read-only", async ({ page }) => {
  await signIn(page, editorEmail, editorSubject);
  await open(page, projects.readonly.id);
  await openSettings(page);
  const dialog = settings(page);
  await expect(dialog.getByRole("button", { name: "Rename project" })).toHaveCount(0);
  await expect(dialog).toContainText(projects.readonly.title);
  await expect(dialog).toContainText("Only the owner or an admin can rename");
  await expect(dialog.getByRole("switch")).toHaveCount(0);
});

test("the owner makes a project public after a confirm and private again", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.visibility.id);
  const pill = page.locator(".app-topbar .app-pill");
  await expect(pill).toHaveText("Private");
  await openSettings(page);
  const dialog = settings(page);
  const toggle = dialog.getByRole("switch", { name: /Visibility/ });
  await expect(toggle).not.toBeChecked();
  await toggle.click();
  // Nothing changed yet: the confirm step explains the publish gate.
  const confirm = dialog.getByRole("group", { name: "Confirm making the project public" });
  await expect(confirm).toContainText("Only nodes marked public are visible to people outside");
  await expect(pill).toHaveText("Private");
  await confirm.getByRole("button", { name: "Cancel" }).click();
  await expect(confirm).toHaveCount(0);
  await expect(pill).toHaveText("Private");
  await toggle.click();
  await confirm.getByRole("button", { name: "Make public" }).click();
  await expect(pill).toHaveText("Public");
  await expect(toggle).toBeChecked();
  await toggle.click();
  await expect(pill).toHaveText("Private");
  await expect(toggle).not.toBeChecked();
});

test("an archived project locks name and visibility", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.frozen.id);
  await openSettings(page);
  const dialog = settings(page);
  await expect(dialog.getByRole("button", { name: "Rename project" })).toHaveCount(0);
  await expect(dialog).toContainText("Archived projects are read-only");
  await expect(dialog.getByRole("switch")).toBeDisabled();
  await expect(dialog).toContainText("Locked while the project is archived");
  await expect(dialog.getByRole("button", { name: "Restore", exact: true })).toBeVisible();
});

test("a signed-in person changes their display name and sees it in the shell", async ({ page }) => {
  await signIn(page, editorEmail, editorSubject);
  await openSettings(page);
  const dialog = settings(page);
  const field = dialog.getByLabel("Display name");
  await field.fill("Edie Editor");
  await dialog.getByRole("button", { name: "Save", exact: true }).first().click();
  await expect(dialog).toContainText("Display name saved.");
  await expect(page.locator(".app-account")).toContainText("Edie Editor");
  // Typing past 200 characters is cut off in the field.
  await field.fill("x".repeat(201));
  await expect(field).toHaveValue("x".repeat(200));
});

for (const scheme of ["light", "dark"] as const) {
  test(
    "axe finds no serious issues in the open Settings dialog (" + scheme + ")",
    async ({ page }) => {
      await signIn(page, ownerEmail, ownerSubject);
      await open(page, projects.shots.id);
      await openSettings(page);
      const dialog = settings(page);
      await dialog.getByRole("radio", { name: scheme === "dark" ? "Dark" : "Light" }).click();
      await expect(page.locator("html")).toHaveAttribute("data-theme", scheme);
      await dialog.getByRole("button", { name: "Rename project" }).click();
      await page.keyboard.press("Escape");
      await expect(dialog.getByRole("button", { name: "Rename project" })).toBeVisible();
      const { violations } = await new AxeBuilder({ page }).analyze();
      expect(
        violations
          .filter((v) => v.impact === "serious" || v.impact === "critical")
          .map((v) => v.id + ": " + v.nodes.map((n) => n.target.join(" ")).join(" | ")),
      ).toEqual([]);
      // 44px targets.
      for (const control of [
        dialog.getByRole("radio").first(),
        dialog.getByRole("button", { name: "Rename project" }),
        dialog.getByRole("button", { name: "Archive…" }),
      ])
        expect((await control.boundingBox())?.height).toBeGreaterThanOrEqual(44);
      mkdirSync(shots, { recursive: true });
      await dialog.screenshot({ path: shots + "settings-" + scheme + ".png" });
    },
  );
}

test("a failed permission lookup says so and Retry restores Rename for an admin", async ({
  page,
}) => {
  await signIn(page, adminEmail, adminSubject);
  await open(page, projects.readonly.id);
  const members = /\/v1\/projects\/[^/]+\/members$/;
  await page.route(members, (route) => route.fulfill({ status: 500, body: "{}" }));
  await openSettings(page);
  const dialog = settings(page);
  await expect(dialog).toContainText("Permissions could not be checked");
  await expect(dialog).not.toContainText("Only the owner or an admin can rename");
  await expect(dialog.getByRole("button", { name: "Rename project" })).toHaveCount(0);
  await page.unroute(members);
  await dialog.getByRole("button", { name: "Retry" }).click();
  await expect(dialog.getByRole("button", { name: "Rename project" })).toBeVisible();
  await expect(dialog).not.toContainText("Permissions could not be checked");
});

test("name fields stop at 200 characters", async ({ page }) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.shots.id);
  await openSettings(page);
  const dialog = settings(page);
  await expect(dialog.getByLabel("Display name")).toHaveAttribute("maxlength", "200");
  await dialog.getByRole("button", { name: "Rename project" }).click();
  await expect(dialog.getByRole("textbox", { name: "Name", exact: true })).toHaveAttribute(
    "maxlength",
    "200",
  );
});

test("closing Share project or Agent tokens opened from Settings returns to Settings", async ({
  page,
}) => {
  await signIn(page, ownerEmail, ownerSubject);
  await open(page, projects.shots.id);
  await openSettings(page);
  for (const [button, name] of [
    ["Share project", /Share/],
    ["Agent tokens", /Agent tokens/],
  ] as const) {
    await settings(page).getByRole("button", { name: button }).click();
    const other = page.getByRole("dialog", { name });
    await expect(other).toBeVisible();
    await other.getByRole("button", { name: "Close" }).click();
    await expect(settings(page)).toBeVisible();
    await expect(settings(page).getByRole("button", { name: "Rename project" })).toBeFocused();
  }
});
