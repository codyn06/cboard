/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// Journal web UI (owner 2026-11-22): tabs, timeline, kind filter, composer for writers, own-entry
// edit/done/delete, read-only viewers, inert Markdown. Same stubbed Supabase issuer as lifecycle.spec.ts.
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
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
const database = `cboard_journal_browser_${randomBytes(6).toString("hex")}`;
const project = newId();
const agentId = newId();
const people = {
  owner: { id: newId(), email: "owner@example.com", sub: `sub-owner-${newId()}`, role: "owner" },
  editor: {
    id: newId(),
    email: "editor@example.com",
    sub: `sub-editor-${newId()}`,
    role: "editor",
  },
  viewer: {
    id: newId(),
    email: "viewer@example.com",
    sub: `sub-viewer-${newId()}`,
    role: "viewer",
  },
};
const BULK = 52;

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
  for (const p of Object.values(people))
    await owner.query("INSERT INTO users(id,email) VALUES($1,$2)", [p.id, p.email]);
  await owner.query("INSERT INTO projects VALUES($1,'Journal fixture','private',$2)", [
    project,
    people.owner.id,
  ]);
  for (const p of Object.values(people))
    await owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [project, p.id, p.role]);
  // Agent entries are seeded directly: the AI journal is written through MCP, never the web app.
  const agentEntry = (title: string, body: string, at: string) =>
    owner.query(
      `INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, tags, created_at)
       VALUES($1,$2,'ai','agent',$3,'did',$4,$5,ARRAY['agent-tag'],$6)`,
      [newId(), project, agentId, title, body, at],
    );
  await agentEntry("Agent finished the import", "Wrote **bold** result", "2026-01-02T10:00:00Z");
  for (let i = 0; i < BULK; i++)
    await agentEntry(
      `Bulk ${String(i).padStart(2, "0")}`,
      "",
      `2025-06-01T10:${String(i).padStart(2, "0")}:00Z`,
    );
  // A teammate's human entry: visible, never editable by the editor.
  await owner.query(
    `INSERT INTO journal_entries(id, project_id, journal, author_kind, author_id, kind, title, body_md, created_at)
     VALUES($1,$2,'human','human',$3,'plan','Owner plan','','2026-01-01T09:00:00Z')`,
    [newId(), project, people.owner.id],
  );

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

async function openJournal(page: Page, who: keyof typeof people) {
  await signIn(page, people[who].email, people[who].sub);
  await page.goto(`/projects/${project}/journal`);
  await expect(page.getByRole("tablist", { name: "Journals" })).toBeVisible();
}
const composer = (page: Page) => page.getByRole("region", { name: "New entry" });
const entry = (page: Page, title: string) => page.getByRole("article", { name: title });

async function addEntry(
  page: Page,
  e: { title: string; kind?: string; body?: string; tags?: string },
) {
  const form = composer(page);
  await form.getByLabel("Title").fill(e.title);
  if (e.kind) await form.getByLabel("Kind").selectOption(e.kind);
  if (e.body) await form.getByLabel("Text (Markdown)").fill(e.body);
  if (e.tags) await form.getByLabel(/^Tags/).fill(e.tags);
  await form.getByRole("button", { name: "Add entry" }).click();
  await expect(entry(page, e.title)).toBeVisible();
}

test("an editor writes, edits, ticks done and deletes a human entry", async ({ page }) => {
  await openJournal(page, "editor");
  await expect(page.getByRole("tab", { name: "Human" })).toHaveAttribute("aria-selected", "true");
  await addEntry(page, {
    title: "Ship the journal",
    kind: "plan",
    body: "First **bold** step\n\n- one\n- two",
    tags: "web, journal ,web",
  });
  const mine = entry(page, "Ship the journal");
  await expect(page.getByRole("status")).toContainText("Entry added.");
  await expect(mine.locator("strong")).toHaveText("bold");
  await expect(mine.getByRole("list", { name: "Tags" }).getByRole("listitem")).toHaveText([
    "web",
    "journal",
  ]);
  await expect(mine).toContainText("You");
  // Newest first: the new entry sits above the owner's older plan.
  await expect(
    page
      .getByRole("list", { name: /Human journal entries/ })
      .getByRole("article")
      .first(),
  ).toHaveAccessibleName("Ship the journal");

  await mine.getByRole("checkbox", { name: "Done" }).click();
  await expect(page.getByRole("status")).toContainText("Marked done.");
  await expect(mine.getByRole("checkbox", { name: "Done" })).toBeChecked();
  await page.reload();
  await expect(
    entry(page, "Ship the journal").getByRole("checkbox", { name: "Done" }),
  ).toBeChecked();

  await page.getByRole("button", { name: "Edit Ship the journal" }).click();
  const edit = page.getByRole("button", { name: "Save changes" }).locator("xpath=ancestor::form");
  await edit.getByLabel("Title").fill("Shipped the journal");
  await edit.getByLabel("Text (Markdown)").fill("Edited text");
  await edit.getByRole("button", { name: "Preview" }).click();
  await expect(edit.getByLabel("Preview of the text")).toHaveText("Edited text");
  await edit.getByRole("button", { name: "Save changes" }).click();
  const edited = entry(page, "Shipped the journal");
  await expect(edited).toContainText("Edited text");
  await expect(page.getByRole("button", { name: "Edit Shipped the journal" })).toBeFocused();

  await page.getByRole("button", { name: "Delete Shipped the journal" }).click();
  await edited.getByRole("button", { name: "Keep entry" }).click();
  await expect(edited).toBeVisible();
  await expect(page.getByRole("button", { name: "Delete Shipped the journal" })).toBeFocused();
  await page.getByRole("button", { name: "Delete Shipped the journal" }).click();
  await edited.getByRole("button", { name: "Delete entry" }).click();
  await expect(edited).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Human journal entries" })).toBeFocused();
  await page.reload();
  await expect(entry(page, "Owner plan")).toBeVisible();
  await expect(edited).toHaveCount(0);
  const { rows } = await owner.query<{ archived: boolean }>(
    "SELECT archived_at IS NOT NULL AS archived FROM journal_entries WHERE title = 'Shipped the journal'",
  );
  expect(rows).toEqual([{ archived: true }]);
});

test("another person's entry has no edit controls; plans show their state", async ({ page }) => {
  await openJournal(page, "editor");
  const plan = entry(page, "Owner plan");
  await expect(plan).toBeVisible();
  await expect(plan).toContainText("Open");
  await expect(plan.getByRole("button")).toHaveCount(0);
  await expect(plan.getByRole("checkbox")).toHaveCount(0);
});

test("the AI tab shows an agent entry without edit controls or a composer", async ({ page }) => {
  await openJournal(page, "editor");
  await expect(composer(page)).toBeVisible();
  const tab = page.getByRole("tab", { name: "AI" });
  await tab.click();
  await expect(tab).toHaveAttribute("aria-selected", "true");
  const agent = entry(page, "Agent finished the import");
  await expect(agent).toBeVisible();
  await expect(agent).toContainText("AI agent");
  await expect(agent.locator("strong")).toHaveText("bold");
  await expect(agent.getByRole("button")).toHaveCount(0);
  await expect(composer(page)).toHaveCount(0);
  await expect(page.getByText("read-only here")).toBeVisible();
  // Keyboard: arrow keys move between tabs.
  await tab.press("ArrowLeft");
  await expect(page.getByRole("tab", { name: "Human" })).toBeFocused();
  await expect(page.getByRole("tab", { name: "Human" })).toHaveAttribute("aria-selected", "true");
});

test("the AI journal pages with Load more", async ({ page }) => {
  await openJournal(page, "editor");
  await page.getByRole("tab", { name: "AI" }).click();
  const articles = page.getByRole("list", { name: /AI journal entries/ }).getByRole("article");
  await expect(articles).toHaveCount(50);
  await page.getByRole("button", { name: "Load more" }).click();
  await expect(articles).toHaveCount(BULK + 1);
  await expect(page.getByRole("button", { name: "Load more" })).toHaveCount(0);
  await expect(entry(page, "Bulk 00")).toBeVisible();
});

test("a viewer reads the journal but sees no composer or controls", async ({ page }) => {
  await openJournal(page, "viewer");
  await expect(entry(page, "Owner plan")).toBeVisible();
  await expect(composer(page)).toHaveCount(0);
  await expect(page.getByText("read-only access")).toBeVisible();
  await expect(entry(page, "Owner plan").getByRole("button")).toHaveCount(0);
  await page.getByRole("tab", { name: "AI" }).click();
  await expect(entry(page, "Agent finished the import")).toBeVisible();
});

test("the kind filter narrows the timeline", async ({ page }) => {
  await openJournal(page, "editor");
  await addEntry(page, { title: "A note entry", kind: "note" });
  await addEntry(page, { title: "An idea entry", kind: "idea" });
  const filter = page.getByLabel("Filter by kind");
  await filter.selectOption("idea");
  await expect(entry(page, "An idea entry")).toBeVisible();
  await expect(entry(page, "A note entry")).toHaveCount(0);
  await expect(entry(page, "Owner plan")).toHaveCount(0);
  await filter.selectOption("plan");
  await expect(entry(page, "Owner plan")).toBeVisible();
  await filter.selectOption("did");
  await expect(page.getByText("No did entries.")).toBeVisible();
  await filter.selectOption("all");
  await expect(entry(page, "A note entry")).toBeVisible();
});

test("Markdown with a script tag renders inert", async ({ page }) => {
  await openJournal(page, "editor");
  await page.evaluate(() => {
    (window as unknown as { xss?: number }).xss = 0;
  });
  await addEntry(page, {
    title: "Hostile entry",
    body: '<script>window.xss=1</script>\n\n<img src="x" onerror="window.xss=1">\n\n[click](javascript:window.xss=1)\n\nafter',
  });
  const hostile = entry(page, "Hostile entry");
  await expect(hostile).toContainText("after");
  expect(await hostile.locator("script, img, iframe").count()).toBe(0);
  await expect(hostile.locator('a[href^="javascript:"]')).toHaveCount(0);
  await hostile
    .getByText("click")
    .click({ trial: true })
    .catch(() => undefined);
  expect(await page.evaluate(() => (window as unknown as { xss?: number }).xss)).toBe(0);
});

test("body headings sit below the entry title level", async ({ page }) => {
  await openJournal(page, "editor");
  await addEntry(page, { title: "Heading entry", body: "# Top\n\n## Next\n\n###### Deep" });
  const e = entry(page, "Heading entry");
  await expect(e.getByRole("heading", { level: 3, name: "Heading entry" })).toBeVisible();
  await expect(e.getByRole("heading", { level: 4, name: "Top" })).toBeVisible();
  await expect(e.getByRole("heading", { level: 5, name: "Next" })).toBeVisible();
  await expect(e.getByRole("heading", { level: 6, name: "Deep" })).toBeVisible();
  await expect(e.locator("h1, h2")).toHaveCount(0);
});

test("unsaved composer and edit text survive a tab switch", async ({ page }) => {
  await openJournal(page, "editor");
  const form = composer(page);
  await form.getByLabel("Title").fill("Half written");
  await form.getByLabel("Text (Markdown)").fill("draft body");
  await form.getByLabel("Kind").selectOption("idea");
  await page.getByRole("tab", { name: "AI" }).click();
  await expect(composer(page)).toHaveCount(0);
  await page.getByRole("tab", { name: "Human" }).click();
  await expect(composer(page).getByLabel("Title")).toHaveValue("Half written");
  await expect(composer(page).getByLabel("Text (Markdown)")).toHaveValue("draft body");
  await expect(composer(page).getByLabel("Kind")).toHaveValue("idea");
  // Saving clears the draft.
  await composer(page).getByRole("button", { name: "Add entry" }).click();
  await expect(entry(page, "Half written")).toBeVisible();
  await page.getByRole("tab", { name: "AI" }).click();
  await page.getByRole("tab", { name: "Human" }).click();
  await expect(composer(page).getByLabel("Title")).toHaveValue("");

  // An edit in progress comes back open with its text; cancel discards it.
  await page.getByRole("button", { name: "Edit Half written" }).click();
  const edit = page.getByRole("button", { name: "Save changes" }).locator("xpath=ancestor::form");
  await edit.getByLabel("Title").fill("Half edited");
  await page.getByRole("tab", { name: "AI" }).click();
  await page.getByRole("tab", { name: "Human" }).click();
  const back = page.getByRole("button", { name: "Save changes" }).locator("xpath=ancestor::form");
  await expect(back.getByLabel("Title")).toHaveValue("Half edited");
  await back.getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("tab", { name: "AI" }).click();
  await page.getByRole("tab", { name: "Human" }).click();
  await expect(page.getByRole("button", { name: "Save changes" })).toHaveCount(0);
  await expect(entry(page, "Half written")).toBeVisible();
});

test("phone width has no horizontal scroll and no serious axe violations", async ({ page }) => {
  await openJournal(page, "editor");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(entry(page, "Owner plan")).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
  await expect(
    page.getByRole("navigation", { name: "Views" }).last().getByRole("link", { name: "Journal" }),
  ).toHaveAttribute("aria-current", "page");
  for (const side of ["Human", "AI"]) {
    await page.getByRole("tab", { name: side }).click();
    const scan = await new AxeBuilder({ page }).analyze();
    expect(
      scan.violations.filter((v) => v.impact === "serious" || v.impact === "critical"),
    ).toEqual([]);
  }
});
