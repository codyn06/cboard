/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
import { test, expect, type Page } from "@playwright/test";
import AxeBuilder from "@axe-core/playwright";
import { mkdirSync } from "node:fs";
import { fileURLToPath as toPath } from "node:url";
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { fileURLToPath } from "node:url";
import { createServer as createVite, type ViteDevServer } from "vite";
import pg from "pg";
import { newId } from "@cboard/contracts";
import { Db, dropDatabaseAfterClose, migrate } from "@cboard/postgres";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { webServerEnv, WEB_PORT } from "./web-server.js";

let admin: pg.Pool, owner: pg.Pool, runtime: pg.Pool, api: Server, vite: ViteDevServer;
const database = `cboard_theme_browser_${randomBytes(6).toString("hex")}`;
const project = newId(),
  privateProject = newId(),
  user = newId(),
  agent = newId(),
  grant = newId();
const web = `http://127.0.0.1:${String(WEB_PORT)}`;
let service: ContributionService, principal: Awaited<ReturnType<AccessService["authenticate"]>>;
const provenance = [{ kind: "url", ref: "https://example.org/graph-acceptance" }];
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
  await owner.query(
    "INSERT INTO projects VALUES($1,'Theme acceptance fixture','public',$3),($2,'Private project must stay hidden','private',$3)",
    [project, privateProject, user],
  );
  await owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
  await owner.query("INSERT INTO workspace_members VALUES($1,$2,'human',NULL)", [project, user]);
  await owner.query("INSERT INTO agent_clients VALUES($1,$2,'browser fixture agent')", [
    agent,
    user,
  ]);
  await owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const token = await issueAccessToken(owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(runtime);
  principal = await access.authenticate(`Bearer ${token.token}`);
  service = new ContributionService(runtime, access);
  // Publish gate (#192): anonymous readers see only nodes marked public, so every hand-written
  // fixture node is marked; repo-derived ones cannot be and stay members-only.
  const submit = service.submitContribution.bind(service);
  service.submitContribution = (
    p: Parameters<typeof submit>[0],
    id: string,
    c: { nodes?: { provenance: { kind: string }[] }[] },
  ) =>
    submit(p, id, {
      ...c,
      nodes: c.nodes?.map((n) =>
        n.provenance.some((x) => x.kind === "repo") ? n : { public: true, ...n },
      ),
    });
  const receipt = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      {
        ref: "requirement",
        type: "requirement",
        title: "Protect the human whiteboard",
        body: "Only humans may change the human whiteboard.",
        provenance,
      },
      {
        ref: "claim",
        type: "claim",
        title: "A contrasting research finding",
        body: "Contradictory claims remain visible as separate records.",
        provenance,
        derivation: "inferred",
      },
      {
        ref: "secret",
        type: "claim",
        title: "Private repository detail",
        provenance: [
          {
            kind: "repo",
            repo: "private-fixture",
            commit: "a".repeat(40),
            path: "private/secret.ts",
            startLine: 1,
            endLine: 8,
          },
        ],
      },
    ],
    edges: [{ type: "contradicts", from: "claim", to: "requirement", provenance }],
  });
  expect(receipt.status).toBe("applied");
  const secret = randomBytes(48);
  api = createServer({
    db: new Db(runtime),
    sessionSecret: secret,
    handler: createGraphHandler({ pool: runtime, sessionSecret: secret }),
    allowedOrigins: [web],
  });
  await new Promise<void>((resolve) => api.listen(0, "127.0.0.1", resolve));
  const apiOrigin = `http://127.0.0.1:${String((api.address() as AddressInfo).port)}`;
  vite = await createVite({
    root: fileURLToPath(new URL("../../apps/web", import.meta.url)),
    configFile: false,
    logLevel: "warn",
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

// Dark mode (owner decision 2026-11-22): Light / Dark / Match system, per device, in localStorage.
// The spec drives it through localStorage, a reload and emulated OS colour scheme; no UI exists yet.
const shots = toPath(new URL("./test-results/theme/", import.meta.url));
const token = (page: Page, name: string) =>
  page.evaluate((n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim(), name);
const theme = (page: Page) => page.evaluate(() => document.documentElement.dataset["theme"]);
const prefer = (page: Page, value: string | null) =>
  page.addInitScript((v) => {
    if (v === null) localStorage.removeItem("cboard.theme");
    else localStorage.setItem("cboard.theme", v);
  }, value);
interface Registry {
  _cyreg?: {
    cy: { nodes: () => { style: (name: string) => string; data: (name: string) => string }[] };
  };
}
const graphNode = (page: Page) =>
  page.evaluate(() => {
    const cy = (document.querySelector(".graph-canvas") as Registry | null)?._cyreg?.cy;
    const node = cy?.nodes()[0];
    return node ? { fill: node.style("background-color"), image: node.data("image") } : null;
  });

test("an explicit preference sets data-theme, color-scheme and the tokens", async ({ page }) => {
  await prefer(page, "dark");
  await page.goto("/");
  expect(await theme(page)).toBe("dark");
  expect(await token(page, "--bg")).toBe("#10131c");
  expect(await page.evaluate(() => document.documentElement.style.colorScheme)).toBe("dark");
  await page.addInitScript(() => {
    localStorage.setItem("cboard.theme", "light");
  });
  await page.reload();
  expect(await theme(page)).toBe("light");
  expect(await token(page, "--bg")).toBe("#f5f6fa");
});

test("system follows the OS live; a bad stored value counts as system", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await prefer(page, "sepia");
  await page.goto("/");
  expect(await theme(page)).toBe("dark");
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(() => theme(page)).toBe("light");
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(() => theme(page)).toBe("dark");
});

test("an explicit choice ignores the OS", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  await prefer(page, "light");
  await page.goto("/");
  expect(await theme(page)).toBe("light");
});

test("the theme is applied before the app code runs (no flash)", async ({ page }) => {
  await prefer(page, "dark");
  await page.route("**/src/main.tsx*", (route) => route.abort());
  await page.goto("/");
  expect(await theme(page)).toBe("dark");
});

test("graph cards are restyled when the theme changes", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/");
  await expect.poll(() => graphNode(page)).not.toBeNull();
  const light = await graphNode(page);
  await page.emulateMedia({ colorScheme: "dark" });
  await expect.poll(async () => (await graphNode(page))?.fill).not.toBe(light?.fill);
  const dark = await graphNode(page);
  expect(dark?.fill).toBe("rgb(25,30,44)");
  expect(dark?.image).not.toBe(light?.image);
});

test("a page loaded in dark draws dark cards from the start", async ({ page }) => {
  await prefer(page, "dark");
  await page.goto("/");
  await expect.poll(async () => (await graphNode(page))?.fill).toBe("rgb(25,30,44)");
  await expect(page.locator(".graph-legend-symbol").first()).toHaveAttribute(
    "src",
    /%23efbb5c|%23a29cff|%236fd4ac|%2393bdff|%237d879d|%23a4adc2/i,
  );
});

test("screenshots: shell and graph, light and dark", async ({ page }) => {
  mkdirSync(shots, { recursive: true });
  await page.setViewportSize({ width: 1440, height: 900 });
  for (const scheme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.goto("/");
    await expect(page.locator(".graph-canvas-label")).toHaveText(/ 1 relationships /);
    await expect.poll(() => graphNode(page)).not.toBeNull();
    await page.waitForTimeout(800);
    await page.screenshot({ path: `${shots}graph-${scheme}.png` });
    await page.locator(".app-sidebar").screenshot({ path: `${shots}shell-${scheme}.png` });
  }
});

// The page canvas takes the html background, else the body's; both pages must follow the theme token.
const canvas = (page: Page) =>
  page.evaluate(() => {
    const own = (el: Element) => getComputedStyle(el).backgroundColor;
    const html = own(document.documentElement);
    return html !== "rgba(0, 0, 0, 0)" ? html : own(document.body);
  });
for (const path of ["/legacy", "/device"])
  test(`${path} uses the theme background in dark mode`, async ({ page }) => {
    await prefer(page, "dark");
    await page.goto(path);
    await expect(page.locator("#root > *").first()).toBeVisible();
    expect(await canvas(page)).toBe("rgb(16, 19, 28)");
    const bodyBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(["rgba(0, 0, 0, 0)", "rgb(16, 19, 28)"]).toContain(bodyBg);
  });

test("printing in dark mode keeps the light palette", async ({ page }) => {
  await prefer(page, "dark");
  await page.goto("/");
  await expect.poll(() => theme(page)).toBe("dark");
  await page.emulateMedia({ media: "print" });
  expect(await token(page, "--bg")).toBe("#f5f6fa");
  expect(await token(page, "--ink")).toBe("#202535");
  expect(await page.evaluate(() => getComputedStyle(document.documentElement).colorScheme)).toBe(
    "light",
  );
});

for (const scheme of ["light", "dark"] as const) {
  const views: [string, () => string][] = [
    ["graph", () => "/"],
    ["documents", () => `/projects/${project}/docs`],
    ["journal", () => `/projects/${project}/journal`],
    ["device", () => "/device"],
  ];
  for (const [name, path] of views)
    test(`axe: no serious or critical violations, ${name}, ${scheme}`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await prefer(page, scheme);
      await page.goto(path());
      await expect(page.locator("main, .app-main, .app").first()).toBeVisible();
      await page.waitForTimeout(500);
      expect(await theme(page)).toBe(scheme);
      const { violations } = await new AxeBuilder({ page }).analyze();
      const bad = violations.filter((v) => v.impact === "serious" || v.impact === "critical");
      expect(
        bad.map(
          (v) =>
            `${v.id}: ${v.nodes.map((n) => `${n.target.join(" ")} ${n.any[0]?.message ?? ""}`).join(" | ")}`,
        ),
      ).toEqual([]);
    });
}
