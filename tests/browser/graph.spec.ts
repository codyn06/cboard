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
    const layer = page
      .getByRole("group", { name: "Layers" })
      .getByRole("button", { name: "Planning", exact: true });
    await expect(layer).toHaveAttribute("aria-pressed", "true");
    await layer.click();
    await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
    await layer.click();
    await page.getByLabel("Derivation", { exact: true }).selectOption("inferred");
    await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
    await page.getByLabel("Derivation", { exact: true }).selectOption("all");
    await page
      .getByRole("navigation", { name: "Views" })
      .getByRole("link", { name: /Document views|Documents/ })
      .click();
    await expect(page).toHaveURL(/\/docs\/prd$/);
    await page.getByRole("link", { name: "Requirements", exact: true }).click();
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
      await page.getByRole("link", { name, exact: true }).click();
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

// Acceptance row 19 clauses not covered above: the legend, a distinct glyph per node type (every
// node is a card since the 2026-11-04 graph-view design, so the glyph carries the type), a
// visible contradicts edge, and a node tap on the canvas itself. The canvas is read through
// Cytoscape's registry on its container (`_cyreg.cy`), so no test hook is added to the app.
interface CyNode {
  id(): string;
  data(key: string): string;
  style(key: string): string;
  renderedPosition(): { x: number; y: number };
}
interface CyEdge {
  data(key: string): string;
  style(key: string): string;
  visible(): boolean;
}
type Registry = { _cyreg?: { cy?: { nodes(): CyNode[]; edges(): CyEdge[] } } };
test("legend, per-type glyphs, the contradicts edge and a canvas tap", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  // Earlier tests may contribute more nodes (e.g. a task); only the fixture requirement and claim are asserted.
  await expect(page.locator(".graph-canvas-label")).toHaveText(/ 1 relationships /);
  const legend = page.locator(".graph-legend");
  const glyph = (type: string) =>
    legend.locator("label", { hasText: new RegExp(`^.?${type}$`) }).locator(".graph-legend-symbol");
  await expect(glyph("requirement")).toHaveCount(1);
  await expect(glyph("claim")).toHaveCount(1);
  expect(await glyph("requirement").getAttribute("src")).not.toBe(
    await glyph("claim").getAttribute("src"),
  );
  // Cytoscape lays out asynchronously; wait until both nodes have shapes.
  const canvas = () =>
    page.evaluate(() => {
      const cy = (document.querySelector(".graph-canvas") as Registry | null)?._cyreg?.cy;
      if (!cy) return null;
      return {
        nodes: cy.nodes().map((n) => ({
          id: n.id(),
          type: n.data("type"),
          shape: n.data("glyph"),
          at: n.renderedPosition(),
        })),
        edges: cy.edges().map((e) => ({
          type: e.data("label"),
          lineStyle: e.style("line-style"),
          visible: e.visible(),
        })),
      };
    });
  await expect
    .poll(
      async () =>
        (await canvas())?.nodes.filter((n) => ["requirement", "claim"].includes(n.type)).length,
    )
    .toBe(2);
  const drawn = await canvas();
  if (!drawn) throw new Error("no graph instance");
  const shapeOf = (type: string) => drawn.nodes.find((n) => n.type === type)?.shape;
  expect(shapeOf("requirement")).toBeTruthy();
  expect(shapeOf("claim")).toBeTruthy();
  expect(shapeOf("requirement")).not.toBe(shapeOf("claim"));
  expect(drawn.edges).toEqual([{ type: "contradicts", lineStyle: "dashed", visible: true }]);
  const requirement = drawn.nodes.find((n) => n.type === "requirement");
  if (!requirement) throw new Error("no requirement node");
  const box = await page.locator(".graph-canvas").boundingBox();
  if (!box) throw new Error("no graph canvas");
  await page.mouse.click(box.x + requirement.at.x, box.y + requirement.at.y);
  const details = page.getByRole("complementary", { name: "Node details" });
  await expect(details).toContainText("Protect the human whiteboard");
  await expect(details).toContainText("https://example.org/graph-acceptance");
});

// App shell (owner UI refactor, 2026-11-04): every view has an address, the back button works,
// document node links open the node in the graph, and controls whose features do not exist yet
// are shown disabled.
test("shell: addresses, back button, node deep links and disabled placeholders", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page).toHaveURL(new RegExp(`/projects/${project}/graph$`));
  for (const name of ["Share project", "Connected agents", "Projects", "Settings"])
    await expect(page.getByRole("button", { name: new RegExp(`^${name}`) })).toBeDisabled();
  const views = page.getByRole("navigation", { name: "Views" });
  await expect(views.getByRole("link", { name: "Knowledge graph" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  await views.getByRole("link", { name: "Document views" }).click();
  await page.getByRole("link", { name: "Plan", exact: true }).click();
  await expect(page).toHaveURL(/\/docs\/plan$/);
  await page.goBack();
  await expect(page).toHaveURL(/\/docs\/prd$/);
  await expect(page.locator(".graph-document")).toContainText("Protect the human whiteboard");
  const nodeLink = page.locator(".doc-node-link").first();
  await expect(nodeLink).toBeVisible();
  await nodeLink.click();
  await expect(page).toHaveURL(/\/graph\?node=/);
  await expect(page.getByRole("complementary", { name: "Node details" })).toContainText(
    "Structurally checked",
  );
  // A reload keeps the selected node.
  await page.reload();
  await expect(page.getByRole("complementary", { name: "Node details" })).toContainText(
    "Expand neighbours",
  );
  await page.getByRole("button", { name: "Close details" }).click();
  await expect(page).toHaveURL(new RegExp(`/projects/${project}/graph$`));
});

test("shell on a phone: menu drawer and bottom tabs", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Graph acceptance fixture");
  const menu = page.getByRole("complementary", { name: "Main menu" });
  await expect(menu).toBeHidden();
  await page.getByRole("button", { name: "Open menu" }).click();
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("button", { name: "Close menu" })).toBeFocused();
  await expect(menu.getByLabel("Project")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(page.getByRole("button", { name: "Open menu" })).toBeFocused();
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("link", { name: "Documents" })
    .click();
  await expect(page).toHaveURL(/\/docs\/prd$/);
  await expect(page.locator(".graph-document")).toContainText("Protect the human whiteboard");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
});

// Owner report (2026-11-04): above 50 nodes the view fell back to a grid, rows of shapes that
// did not read as a graph. Larger graphs must still get a force-directed layout, and code
// (project context) nodes start hidden. Runs last: it adds 60 nodes to the shared fixture.
test("larger graphs keep a force-directed layout and code nodes start hidden", async ({ page }) => {
  const nodes = Array.from({ length: 60 }, (_, i) => ({
    ref: `chain-${String(i)}`,
    type: "idea",
    // Distinct titles: near-identical ones are rejected as probable duplicates.
    title: `Layout idea ${newId()}`,
    provenance,
  }));
  const applied = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes,
    edges: nodes.slice(1).map((n, i) => ({
      type: "supports",
      from: nodes[i]?.ref ?? "",
      to: n.ref,
      provenance,
    })),
  });
  expect(applied.status).toBe("applied");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  const codeLayer = page
    .getByRole("group", { name: "Layers" })
    .getByRole("button", { name: "Project context", exact: true });
  await expect(codeLayer).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator(".graph-canvas-label")).toHaveText(/ 60 relationships /, {
    timeout: 10000,
  });
  const positions = await page.evaluate(() => {
    const cy = (
      document.querySelector(".graph-canvas") as {
        _cyreg?: { cy?: { nodes(): { position(): { x: number; y: number } }[] } };
      } | null
    )?._cyreg?.cy;
    return cy?.nodes().map((n) => n.position()) ?? [];
  });
  expect(positions.length).toBeGreaterThan(50);
  // A grid puts every node on a handful of shared rows and columns; a force layout does not.
  const rows = new Set(positions.map((p) => Math.round(p.y)));
  const columns = new Set(positions.map((p) => Math.round(p.x)));
  expect(rows.size).toBeGreaterThan(positions.length / 2);
  expect(columns.size).toBeGreaterThan(positions.length / 2);
  await page.screenshot({ path: "test-results/graph-larger-layout.png", fullPage: true });
});
