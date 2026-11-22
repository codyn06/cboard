/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
// Publish gate web UI (#192): the node details panel shows Public / Members only and lets editors,
// admins and the owner flip it. Same stubbed Supabase issuer as journal.spec.ts.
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
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { webServerEnv, WEB_PORT } from "./web-server.js";

const STUB = "https://stub.supabase.test";
const ISSUER = `${STUB}/auth/v1`;
const web = `http://127.0.0.1:${String(WEB_PORT)}`;
const database = `cboard_node_public_browser_${randomBytes(6).toString("hex")}`;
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
const grantId = newId();
const nodeIds: Record<string, string> = {};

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
  await owner.query("INSERT INTO projects VALUES($1,'Node public fixture','public',$2)", [
    project,
    people.owner.id,
  ]);
  for (const p of Object.values(people))
    await owner.query("INSERT INTO project_members VALUES($1,$2,$3,NULL)", [project, p.id, p.role]);
  // Nodes are contributed by an agent, like in production: two hand-written, one repo-derived.
  await owner.query("INSERT INTO workspace_members VALUES($1,$2,'human',NULL)", [
    project,
    people.owner.id,
  ]);
  await owner.query("INSERT INTO agent_clients VALUES($1,$2,'node-public fixture agent')", [
    agentId,
    people.owner.id,
  ]);
  await owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute','graph:context'],NULL)",
    [grantId, agentId, project, people.owner.id],
  );
  const token = await issueAccessToken(owner, grantId, new Date(Date.now() + 3600000));
  const access = new AccessService(runtime);
  const principal = await access.authenticate(`Bearer ${token.token}`);
  const provenance = [{ kind: "url" as const, ref: "https://example.org/node-public" }];
  const receipt = await new ContributionService(runtime, access).submitContribution(
    principal,
    project,
    {
      contributionId: newId(),
      nodes: [
        { ref: "a", type: "requirement", title: "Editor note", body: "Note body", provenance },
        { ref: "b", type: "requirement", title: "Viewer note", body: "Note body", provenance },
        { ref: "c", type: "requirement", title: "Failing note", body: "Note body", provenance },
        {
          ref: "code",
          type: "claim",
          title: "Repository detail",
          provenance: [
            {
              kind: "repo" as const,
              repo: "fixture",
              commit: "a".repeat(40),
              path: "a.ts",
              startLine: 1,
              endLine: 2,
            },
          ],
        },
      ],
      edges: [],
    },
  );
  expect(receipt.status).toBe("applied");
  const rows = await owner.query<{ id: string; title: string }>(
    "SELECT id, title FROM graph_nodes WHERE project_id=$1",
    [project],
  );
  for (const r of rows.rows) nodeIds[r.title] = r.id;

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

async function openNode(page: Page, title: string) {
  await page.goto(`/projects/${project}/graph?node=${nodeIds[title] ?? ""}`);
  await expect(page.getByRole("heading", { name: title, level: 2 })).toBeVisible();
}
const visibility = (page: Page) => page.getByRole("group", { name: "Visibility" });
const toggle = (page: Page) => page.getByRole("button", { name: "Publish this node" });

test("an editor marks a note public and an anonymous reader then sees it", async ({
  page,
  browser,
}) => {
  await signIn(page, people.editor.email, people.editor.sub);
  await openNode(page, "Editor note");
  await expect(visibility(page)).toContainText("Members only");
  await expect(toggle(page)).toHaveAttribute("aria-pressed", "false");
  await toggle(page).click();
  await expect(visibility(page)).toContainText("Public");
  await expect(toggle(page)).toHaveAttribute("aria-pressed", "true");
  await expect
    .poll(
      async () =>
        (
          await owner.query("SELECT 1 FROM graph_node_public WHERE node_id=$1", [
            nodeIds["Editor note"],
          ])
        ).rowCount,
    )
    .toBe(1);

  const guest = await browser.newPage({ baseURL: web });
  await openNode(guest, "Editor note");
  await expect(visibility(guest)).toHaveCount(0);
  await expect(toggle(guest)).toHaveCount(0);
  await guest.goto(`/projects/${project}/graph?node=${nodeIds["Viewer note"] ?? ""}`);
  await expect(guest.getByRole("heading", { name: "Viewer note", level: 2 })).toHaveCount(0);
  await guest.close();

  await toggle(page).click();
  await expect(visibility(page)).toContainText("Members only");
});

test("a viewer sees the state read-only", async ({ page }) => {
  await signIn(page, people.viewer.email, people.viewer.sub);
  await openNode(page, "Viewer note");
  await expect(visibility(page)).toContainText("Members only");
  await expect(toggle(page)).toHaveCount(0);
});

test("a repository-derived node shows it is never public and has no toggle", async ({ page }) => {
  await signIn(page, people.owner.email, people.owner.sub);
  await openNode(page, "Repository detail");
  await expect(visibility(page)).toContainText("Members only (code is never public)");
  await expect(toggle(page)).toHaveCount(0);
});

test("a refused change rolls back and shows an error", async ({ page }) => {
  await signIn(page, people.editor.email, people.editor.sub);
  await openNode(page, "Failing note");
  await page.route("**/visibility", (route) =>
    route.fulfill({
      status: 403,
      contentType: "application/json",
      body: JSON.stringify({ error: { code: "forbidden", message: "Not allowed" } }),
    }),
  );
  await toggle(page).click();
  await expect(visibility(page).getByRole("alert")).toContainText("Not allowed");
  await expect(visibility(page)).toContainText("Members only");
  await expect(toggle(page)).toHaveAttribute("aria-pressed", "false");
});
