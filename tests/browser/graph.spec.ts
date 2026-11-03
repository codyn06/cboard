/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
import { test, expect } from "@playwright/test";
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { fileURLToPath } from "node:url";
import { createServer as createVite, type ViteDevServer } from "vite";
import pg from "pg";
import { newId } from "@cboard/contracts";
import { Db, migrate } from "@cboard/postgres";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService, renderView, GraphReader } from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { webServerEnv, WEB_PORT } from "./web-server.js";

let admin: pg.Pool, owner: pg.Pool, runtime: pg.Pool, api: Server, vite: ViteDevServer;
const database = `cboard_graph_browser_${randomBytes(6).toString("hex")}`;
const project = newId(),
  privateProject = newId(),
  user = newId(),
  agent = newId(),
  grant = newId();
const web = `http://127.0.0.1:${String(WEB_PORT)}`;
let service: ContributionService,
  reader: GraphReader,
  principal: Awaited<ReturnType<AccessService["authenticate"]>>;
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
    "INSERT INTO projects VALUES($1,'Graph acceptance fixture','public',$3),($2,'Private project must stay hidden','private',$3)",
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
  reader = new GraphReader(runtime, access);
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
    await admin.query(`DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
    await admin.end();
  }
});

for (const width of [390, 834, 1440])
  test(`read-only graph and document views at ${String(width)}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await page.goto("/");
    await expect(
      page.getByRole("heading", { level: 1, name: "Graph acceptance fixture" }),
    ).toBeVisible();
    await expect(page.locator(".graph-canvas canvas").first()).toBeVisible();
    await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
    expect(
      await page.getByRole("option", { name: "Private project must stay hidden" }).count(),
    ).toBe(0);
    await page.screenshot({
      path: `test-results/graph-canvas-${String(width)}.png`,
      fullPage: true,
    });
    await page.getByText("Browse nodes with the keyboard").click();
    await page.getByRole("button", { name: "Protect the human whiteboard", exact: true }).click();
    await expect(page.getByRole("complementary", { name: "Node details" })).toContainText(
      "https://example.org/graph-acceptance",
    );
    await page.getByRole("button", { name: "Expand neighbours" }).click();
    await page.getByRole("button", { name: "Close details" }).click();
    const layer = page.locator(".graph-layers").getByLabel("planning", { exact: true });
    if (!(await layer.isVisible())) await page.locator(".graph-layers summary").click();
    await layer.uncheck();
    await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
    await layer.check();
    await page.getByLabel("Derivation", { exact: true }).selectOption("inferred");
    await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
    await page.getByLabel("Derivation", { exact: true }).selectOption("all");
    await page.getByRole("button", { name: "Requirements", exact: true }).click();
    await expect(page.locator(".graph-document")).toContainText("Protect the human whiteboard");
    await expect(page.locator(".graph-document")).not.toContainText("Private repository detail");
    await page.screenshot({ path: `test-results/graph-prd-${String(width)}.png`, fullPage: true });
    const expected = await renderView(reader, { kind: "anonymous" }, project, "prd");
    const download = page.waitForEvent("download");
    await page.getByRole("button", { name: "Export Markdown" }).click();
    const file = await download;
    const stream = await file.createReadStream();
    const buffers: Buffer[] = [];
    for await (const chunk of stream) buffers.push(Buffer.from(chunk as Uint8Array));
    expect(Buffer.concat(buffers).toString("utf8")).toBe(expected.markdown);
    for (const name of ["Research", "Plan", "Handoff"]) {
      await page.getByRole("button", { name, exact: true }).click();
      await expect(page.locator(".graph-document")).toContainText("Structurally checked");
    }
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    ).toBe(true);
    await page.screenshot({ path: `test-results/graph-${String(width)}.png`, fullPage: true });
  });
test("polls new contributions and renders their provenance without write controls", async ({
  page,
}) => {
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  const applied = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: [
      {
        type: "task",
        title: "A newly contributed task",
        body: "Next step",
        status: "planned",
        provenance,
      },
    ],
  });
  expect(applied.status).toBe("applied");
  await expect(page.locator(".graph-canvas-label")).toContainText("3 nodes", { timeout: 10000 });
  await expect(
    page.getByRole("button", { name: /create node|edit node|delete node/i }),
  ).toHaveCount(0);
});
