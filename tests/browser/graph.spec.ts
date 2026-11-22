/* eslint-disable @typescript-eslint/no-unnecessary-condition -- Cleanup must tolerate a failing beforeAll before pool/server assignment. */
import { test, expect, type Page } from "@playwright/test";
import { randomBytes } from "node:crypto";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { fileURLToPath } from "node:url";
import { createServer as createVite, type ViteDevServer } from "vite";
import pg from "pg";
import { newId } from "@cboard/contracts";
import { Db, dropDatabaseAfterClose, migrate } from "@cboard/postgres";
import { AccessService, issueAccessToken } from "@cboard/access";
import { ContributionService, renderView, GraphReader, type GraphResult } from "@cboard/graph";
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
    await dropDatabaseAfterClose(admin, database);
    await admin.end();
  }
});

test("graph polling merges node and edge deltas without a full reload", async ({ page }) => {
  let revision = 10;
  let fullLoads = 0;
  let original: GraphResult;
  const addedId = newId();
  const edgeId = newId();
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (!params.has("since")) {
      fullLoads++;
      const response = await route.fetch();
      original = (await response.json()) as GraphResult;
      await route.fulfill({ json: { ...original, revision, readContext: true } });
      return;
    }
    const since = Number(params.get("since"));
    const first = original.nodes[0];
    if (!first) throw new Error("Missing fixture node");
    const added = {
      ...first,
      id: addedId,
      title: "A newly added project goal",
      revision: 1,
      graphRevision: 11,
    };
    const nodes =
      since >= revision
        ? []
        : revision === 11
          ? [
              {
                ...first,
                title: "A revised project requirement",
                revision: first.revision + 1,
                graphRevision: 11,
              },
              added,
            ]
          : revision === 12
            ? [
                {
                  ...first,
                  lifecycle: "withdrawn",
                  revision: first.revision + 2,
                  graphRevision: 12,
                },
              ]
            : [];
    await route.fulfill({
      json: { nodes, edges: [], revision, readContext: true, truncated: false },
    });
  });
  await page.route("**/edges?*", async (route) => {
    const originalEdge = original.edges[0];
    const remainingNode = original.nodes[1];
    if (!originalEdge || !remainingNode) throw new Error("Missing fixture edge or node");
    const edges =
      revision === 13
        ? [
            {
              ...originalEdge,
              id: edgeId,
              type: "supports",
              from: remainingNode.id,
              to: addedId,
              revision: 1,
              graphRevision: 13,
            },
          ]
        : [];
    await route.fulfill({ json: { edges, revision, truncated: false } });
  });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  revision = 11;
  await page.clock.fastForward(5000);
  await expect(page.locator(".graph-node-list")).toContainText("A revised project requirement");
  await expect(page.locator(".graph-node-list")).toContainText("A newly added project goal");
  await expect(page.locator(".graph-canvas-label")).toContainText("3 nodes");
  expect(fullLoads).toBe(1);

  revision = 12;
  await page.clock.fastForward(5000);
  await expect(page.locator(".graph-node-list")).not.toContainText("A revised project requirement");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");

  revision = 13;
  await page.clock.fastForward(5000);
  await expect
    .poll(() =>
      page.locator(".graph-canvas").evaluate((element) => {
        const canvas = element as unknown as {
          _cyreg?: {
            cy?: {
              edges: () => {
                map: (f: (edge: { data: (key: string) => unknown }) => unknown) => unknown[];
              };
            };
          };
        };
        return canvas._cyreg?.cy?.edges().map((edge) => edge.data("relation")) ?? [];
      }),
    )
    .toContain("supports");
  expect(fullLoads).toBe(1);
});

test("graph delta restores unchanged incident edges when a node re-enters a status filter", async ({
  page,
}) => {
  let revision = 10;
  let fullLoads = 0;
  let original: GraphResult;
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (!params.has("since")) {
      fullLoads++;
      if (fullLoads === 1) {
        const response = await route.fetch();
        original = (await response.json()) as GraphResult;
      }
      await route.fulfill({
        json: {
          ...original,
          revision,
          readContext: true,
          nodes: original.nodes.map((node) => ({ ...node, status: "open" })),
        },
      });
      return;
    }
    const first = original.nodes[0];
    if (!first) throw new Error("Missing fixture node");
    const changed = Number(params.get("since")) < revision;
    await route.fulfill({
      json: {
        nodes: changed
          ? [
              {
                ...first,
                status: revision === 11 ? "closed" : "open",
                revision,
                graphRevision: revision,
              },
            ]
          : [],
        edges: changed && params.get("incident_edges") === "true" ? original.edges : [],
        revision,
        readContext: true,
        truncated: false,
      },
    });
  });
  await page.route("**/edges?*", async (route) => {
    await route.fulfill({ json: { edges: [], revision, truncated: false } });
  });
  const edgeCount = () =>
    page.locator(".graph-canvas").evaluate((element) => {
      const canvas = element as unknown as {
        _cyreg?: { cy?: { edges: () => { length: number } } };
      };
      return canvas._cyreg?.cy?.edges().length ?? 0;
    });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  await page.getByLabel("Status", { exact: true }).fill("open,planned");
  await expect.poll(() => fullLoads).toBe(2);
  await expect.poll(edgeCount).toBe(1);
  revision = 11;
  await page.clock.fastForward(5000);
  await expect(page.locator(".graph-canvas-label")).toContainText("1 node");
  await expect.poll(edgeCount).toBe(0);
  revision = 12;
  await page.clock.fastForward(5000);
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  await expect.poll(edgeCount).toBe(1);
  expect(fullLoads).toBe(2);
});

test("graph delta retries failed edge pages without applying partial node changes", async ({
  page,
}) => {
  let revision = 10;
  let fullLoads = 0;
  let edgeReads = 0;
  let original: GraphResult;
  const deltaRevisions: string[] = [];
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (!params.has("since")) {
      fullLoads++;
      const response = await route.fetch();
      original = (await response.json()) as GraphResult;
      await route.fulfill({ json: { ...original, revision, readContext: true } });
      return;
    }
    const first = original.nodes[0];
    if (!first) throw new Error("Missing fixture node");
    if (params.get("limit") === "300") deltaRevisions.push(params.get("since") ?? "");
    await route.fulfill({
      json: {
        nodes:
          Number(params.get("since")) < revision
            ? [{ ...first, title: "A complete retried delta", revision, graphRevision: revision }]
            : [],
        edges: [],
        revision,
        readContext: true,
        truncated: false,
      },
    });
  });
  await page.route("**/edges?*", async (route) => {
    edgeReads++;
    if (edgeReads === 2) {
      await route.fulfill({ status: 500, json: { message: "Interrupted second edge page" } });
      return;
    }
    const params = new URL(route.request().url()).searchParams;
    const edge = original.edges[0];
    if (!edge) throw new Error("Missing fixture edge");
    await route.fulfill({
      json: params.has("cursor")
        ? { edges: [], revision, truncated: false }
        : { edges: [edge], revision, truncated: true, nextCursor: edge.id },
    });
  });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  revision = 11;
  await page.clock.fastForward(5000);
  await expect(page.getByText("Request failed (500)")).toBeVisible();
  await expect(page.locator(".graph-node-list")).not.toContainText("A complete retried delta");
  await page.clock.fastForward(5000);
  await expect(page.locator(".graph-node-list")).toContainText("A complete retried delta");
  await expect(page.getByText("Request failed (500)")).toHaveCount(0);
  expect(deltaRevisions).toEqual(["10", "10"]);
  expect(fullLoads).toBe(1);
});

for (const change of ["revision", "access"] as const) {
  test(`graph delta reloads when ${change} changes between node and edge reads`, async ({
    page,
  }) => {
    let revision = 10;
    let readContext = true;
    let fullLoads = 0;
    let original: GraphResult;
    await page.clock.install();
    await page.route("**/query?*", async (route) => {
      const params = new URL(route.request().url()).searchParams;
      if (!params.has("since")) {
        fullLoads++;
        if (fullLoads === 1) {
          const response = await route.fetch();
          original = (await response.json()) as GraphResult;
        }
        await route.fulfill({
          json: {
            ...original,
            revision,
            readContext,
            nodes: original.nodes
              .slice(readContext ? 0 : 1)
              .map((node) => ({ ...node, title: `${node.title} at revision ${String(revision)}` })),
          },
        });
        return;
      }
      const first = original.nodes[0];
      if (!first) throw new Error("Missing fixture node");
      await route.fulfill({
        json: {
          nodes:
            Number(params.get("since")) < revision
              ? [{ ...first, title: "An unconfirmed delta", revision, graphRevision: revision }]
              : [],
          edges: [],
          revision,
          readContext,
          truncated: false,
        },
      });
    });
    await page.route("**/edges?*", async (route) => {
      if (change === "revision") revision = 12;
      else readContext = false;
      await route.fulfill({ json: { edges: [], revision, truncated: false } });
    });
    await page.goto("/");
    await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
    revision = 11;
    await page.clock.fastForward(5000);
    await expect.poll(() => fullLoads).toBe(2);
    await expect(page.locator(".graph-node-list")).not.toContainText("An unconfirmed delta");
    if (change === "access")
      await expect(page.locator(".graph-canvas-label")).toContainText("1 node");
    else await expect(page.locator(".graph-node-list")).toContainText("at revision 12");
  });
}

test("graph polling probes revisions and pauses while hidden", async ({ page }) => {
  let revision = 10;
  let readContext = true;
  const queries: URLSearchParams[] = [];
  let listedNodes: GraphResult["nodes"] = [];
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    queries.push(params);
    if (params.has("since")) {
      await route.fulfill({
        json: {
          nodes:
            Number(params.get("since")) < revision
              ? listedNodes.slice(0, Number(params.get("limit"))).map((node) => ({
                  ...node,
                  title: `${node.title} (revision ${String(revision)})`,
                  revision,
                  graphRevision: revision,
                }))
              : [],
          edges: [],
          revision,
          readContext,
          truncated: false,
        },
      });
    } else {
      const response = await route.fetch();
      const graph = (await response.json()) as GraphResult;
      listedNodes = graph.nodes;
      await route.fulfill({
        json: {
          ...graph,
          revision,
          readContext,
          nodes: graph.nodes.slice(0, readContext ? undefined : 1).map((n) => ({
            ...n,
            title: `${n.title} (revision ${String(revision)})`,
          })),
        },
      });
    }
  });
  await page.route("**/edges?*", async (route) => {
    await route.fulfill({ json: { edges: [], revision, truncated: false } });
  });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  const fullLoads = () => queries.filter((q) => !q.has("since")).length;
  const probes = () => queries.filter((q) => q.has("since"));
  expect(fullLoads()).toBe(1);

  await page.clock.fastForward(5000);
  await expect.poll(() => queries.length).toBe(2);
  expect(probes().map((q) => [...q.entries()])).toEqual([
    [
      ["since", "10"],
      ["limit", "1"],
    ],
  ]);
  expect(fullLoads()).toBe(1);

  revision = 11;
  await expect
    .poll(async () => {
      await page.clock.fastForward(5000);
      return page.locator(".graph-node-list button").first().textContent();
    })
    .toContain("(revision 11)");
  await page.clock.fastForward(5000);
  await expect.poll(() => probes().at(-1)?.get("since")).toBe("11");
  expect(fullLoads()).toBe(1);

  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  const beforeHidden = queries.length;
  await page.clock.fastForward(15000);
  expect(queries).toHaveLength(beforeHidden);
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await expect.poll(() => queries.length).toBe(beforeHidden + 1);
  expect(probes().at(-1)?.get("since")).toBe("11");
  expect(fullLoads()).toBe(1);

  readContext = false;
  await expect
    .poll(async () => {
      if (fullLoads() < 2) await page.clock.fastForward(5000);
      return fullLoads();
    })
    .toBe(2);
  await expect(page.locator(".graph-canvas-label")).toContainText("1 node");
});

test("graph polling retries a failed first load at revision zero", async ({ page }) => {
  let fullLoads = 0;
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (!params.has("since") && ++fullLoads === 1) {
      await route.fulfill({
        status: 500,
        json: { code: "INTERNAL", message: "First graph load failed" },
      });
      return;
    }
    await route.fulfill({ json: { nodes: [], edges: [], revision: 0, truncated: false } });
  });
  await page.goto("/");
  await expect(page.getByText("Request failed (500)")).toBeVisible();
  await page.clock.fastForward(5000);
  await expect.poll(() => fullLoads).toBe(2);
  await expect(page.getByText("Request failed (500)")).toHaveCount(0);
});

test("graph polling catches a revision change between pages", async ({ page }) => {
  let firstPages = 0;
  await page.clock.install();
  await page.route("**/query?*", async (route) => {
    const params = new URL(route.request().url()).searchParams;
    if (params.has("since") || params.has("cursor")) {
      await route.fulfill({
        json: { nodes: [], edges: [], revision: 11, readContext: false, truncated: false },
      });
      return;
    }
    const response = await route.fetch();
    const graph = (await response.json()) as GraphResult;
    await route.fulfill({
      json: {
        ...graph,
        ...(++firstPages === 1
          ? { revision: 10, nextCursor: graph.nodes[0]?.id }
          : { revision: 11 }),
      },
    });
  });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("2 nodes");
  expect(firstPages).toBe(1);
  await page.clock.fastForward(5000);
  await expect.poll(() => firstPages).toBe(2);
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
    // Phones keep the secondary filters behind "Filters".
    if (width < 700) await page.getByRole("button", { name: /^Filters/ }).click();
    await page.getByLabel("Derivation", { exact: true }).selectOption("inferred");
    await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
    await page.getByLabel("Derivation", { exact: true }).selectOption("all");
    await page
      .getByRole("navigation", { name: "Views" })
      .getByRole("link", { name: /Document views|Documents/ })
      .click();
    await expect(page).toHaveURL(/\/docs\/prd$/);
    // No pages are written in this fixture: the document is empty and the raw listing shows the graph.
    await expect(page.getByRole("heading", { level: 1, name: "No document yet" })).toBeVisible();
    const toggle = page.getByRole("button", { name: "Raw graph listing" });
    await toggle.click();
    await expect(page.locator(".graph-document")).toContainText("Protect the human whiteboard");
    await expect(page.locator(".graph-document")).not.toContainText("Private repository detail");
    await page.screenshot({ path: `test-results/graph-prd-${String(width)}.png`, fullPage: true });
    const expected = await renderView(reader, { kind: "anonymous" }, project, "prd");
    expect(expected.markdown).toContain("Protect the human whiteboard");
    // Below the 1100px breakpoint the navbar is a drawer behind "Contents".
    for (const name of ["Research", "Plan", "Handoff"]) {
      if (width < 1100) await page.getByRole("button", { name: "Contents", exact: true }).click();
      await page
        .getByRole("navigation", { name: "Documents" })
        .getByRole("link", { name, exact: true })
        .click();
      await page.getByRole("button", { name: "Raw graph listing" }).click();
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
  for (const name of ["Share project", "Connected agents", "Projects"])
    await expect(page.getByRole("button", { name: new RegExp(`^${name}`) })).toBeDisabled();
  // Settings is a real control now.
  await expect(page.getByRole("button", { name: "Settings", exact: true })).toBeEnabled();
  const views = page.getByRole("navigation", { name: "Views" });
  await expect(views.getByRole("link", { name: "Knowledge graph" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  await views.getByRole("link", { name: "Document views" }).click();
  await page
    .getByRole("navigation", { name: "Documents" })
    .getByRole("link", { name: "Plan", exact: true })
    .click();
  await expect(page).toHaveURL(/\/docs\/plan$/);
  await page.goBack();
  await expect(page).toHaveURL(/\/docs\/prd$/);
  await page.getByRole("button", { name: "Raw graph listing" }).click();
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
  await expect(page.getByRole("heading", { level: 1, name: "No document yet" })).toBeVisible();
  await page.getByRole("button", { name: "Raw graph listing" }).click();
  await expect(page.locator(".graph-document")).toContainText("Protect the human whiteboard");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
});

// UI controls research (cboard graph, 2026-11-04): focus and context, highlighted search,
// keyboard walking, focus mode, the command palette and the shortcut sheet.
type ClassRegistry = {
  _cyreg?: {
    cy?: {
      nodes(): { id(): string; data(k: string): string; hasClass(c: string): boolean }[];
      edges(): { hasClass(c: string): boolean }[];
    };
  };
};
const classes = (page: Page) =>
  page.evaluate(() => {
    const cy = (document.querySelector(".graph-canvas") as ClassRegistry | null)?._cyreg?.cy;
    return {
      nodes: (cy?.nodes() ?? []).map((n) => ({
        type: n.data("type"),
        faded: n.hasClass("faded"),
        match: n.hasClass("match"),
      })),
      edgeNear: (cy?.edges() ?? []).some((e) => e.hasClass("near")),
    };
  });

test("search highlights matches without hiding the rest; 'Only matches' hides them", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("1 relationships");
  await page.getByRole("searchbox", { name: "Search" }).fill("contrasting");
  await expect(page.getByText("1 match", { exact: true })).toBeVisible();
  await page.waitForTimeout(600);
  await page.screenshot({ path: "test-results/graph-search-1440.png" });
  await expect
    .poll(async () => (await classes(page)).nodes.find((n) => n.type === "claim")?.match)
    .toBe(true);
  const drawn = await classes(page);
  expect(drawn.nodes.find((n) => n.type === "requirement")?.faded).toBe(true);
  // Highlighting keeps every node on the canvas.
  await expect(page.locator(".graph-canvas-label")).not.toContainText(" 1 nodes");
  await page.getByRole("button", { name: "Only matches" }).click();
  await expect(page.locator(".graph-canvas-label")).toContainText("1 nodes");
  await page.getByRole("button", { name: "Reset view" }).click();
  // With no search, the toggle is not offered at all.
  await expect(page.getByRole("button", { name: "Only matches" })).toBeHidden();
});

test("selection fades unrelated nodes; the keyboard walks neighbours and focus mode narrows", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("1 relationships");
  const details = page.getByRole("complementary", { name: "Node details" });
  const canvas = page.locator(".graph-canvas");
  await canvas.focus();
  await page.keyboard.press("ArrowRight");
  const first = (await details.getByRole("heading", { level: 2 }).textContent()) ?? "";
  expect(["Protect the human whiteboard", "A contrasting research finding"]).toContain(first);
  await expect(page).toHaveURL(/\?node=/);
  // The selection and its neighbour stay bright; the edge between them is emphasised.
  await expect.poll(async () => (await classes(page)).edgeNear).toBe(true);
  const lit = (await classes(page)).nodes.filter((n) => ["requirement", "claim"].includes(n.type));
  expect(lit.every((n) => !n.faded)).toBe(true);
  await page.keyboard.press("ArrowRight");
  await expect(page.getByText(/^1 of 1: contradicts/)).toBeAttached();
  await page.keyboard.press("Enter");
  await expect(details.getByRole("heading", { level: 2 })).not.toHaveText(first);
  await page.keyboard.press("Backspace");
  await expect(details.getByRole("heading", { level: 2 })).toHaveText(first);
  await expect(details.getByText("Connected (1)")).toBeVisible();

  await details.getByRole("button", { name: "Focus on this node" }).click();
  await expect(page).toHaveURL(/focus=1$/);
  await expect(page.getByRole("status").filter({ hasText: "Focused on" })).toContainText(first);
  await page.screenshot({ path: "test-results/graph-focus-1440.png" });
  await page.getByRole("button", { name: "2 levels" }).click();
  await expect(page).toHaveURL(/focus=2$/);
  await page.goBack();
  await expect(page).toHaveURL(/focus=1$/);
  await page.getByRole("button", { name: "Show whole graph" }).click();
  await expect(page).not.toHaveURL(/focus=/);
  await expect(page.getByRole("group", { name: "Layers" })).toBeVisible();
  await canvas.focus();
  await page.keyboard.press("Escape");
  await expect(details).toContainText("Select a node");
});

test("command palette and shortcut sheet", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("nodes");
  // "?" outside text fields opens the shortcut list.
  await page.locator("body").press("?");
  const sheet = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(sheet).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();

  await page.keyboard.press("Control+/");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await expect(palette).toBeVisible();
  const input = palette.getByRole("combobox");
  await expect(input).toBeFocused();
  await input.fill("plan");
  await expect(palette.getByRole("option", { name: "Plan" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await page.screenshot({ path: "test-results/palette-1440.png" });
  await page.keyboard.press("Enter");
  await expect(palette).toBeHidden();
  await expect(page).toHaveURL(/\/docs\/plan$/);

  // The visible button opens the same palette; node search reaches the graph.
  await page.getByRole("button", { name: /Search or jump to/ }).click();
  await input.fill("Protect the human");
  const node = palette.getByRole("option", { name: /Protect the human whiteboard/ });
  await expect(node).toBeVisible();
  await node.click();
  await expect(page).toHaveURL(/\/graph\?node=/);
  await expect(page.getByRole("complementary", { name: "Node details" })).toContainText(
    "Protect the human whiteboard",
  );
  // View commands appear only where a view handles them.
  await page.keyboard.press("Control+/");
  await input.fill("fit");
  await expect(palette.getByRole("option", { name: "Fit to content" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(palette).toBeHidden();
});

test("graph on a phone: filters behind a toggle and details in a bottom sheet", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText("nodes");
  const derivation = page.getByLabel("Derivation", { exact: true });
  await expect(derivation).toBeHidden();
  await page.getByRole("button", { name: /^Filters/ }).click();
  await expect(derivation).toBeVisible();
  await page.getByRole("button", { name: /^Filters/ }).click();
  await page.getByText("Browse nodes with the keyboard").click();
  await page.getByRole("button", { name: "Protect the human whiteboard", exact: true }).click();
  const details = page.getByRole("complementary", { name: "Node details" });
  await expect(details).toHaveAttribute("data-sheet", "half");
  await page.screenshot({ path: "test-results/graph-sheet-390.png" });
  const box = await details.boundingBox();
  if (!box) throw new Error("no sheet");
  // The sheet rests above the bottom tabs and leaves the top of the graph visible.
  expect(box.y).toBeGreaterThan(844 * 0.35);
  await details.getByRole("button", { name: "Collapse details" }).click();
  await expect(details).toHaveAttribute("data-sheet", "peek");
  await details.getByRole("button", { name: "Expand details" }).click();
  await details.getByRole("button", { name: "Close details" }).click();
  await expect(details).toHaveAttribute("data-sheet", "none");
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
});

// Owner requests (2026-11-05): the whiteboard and the graph navigate the same way, and the
// wheel zooms instead of scrolling. The shared "− 100% + Fit" control and keys work on both
// (the board side is in boards.spec.ts).
test("graph navigation follows the shared canvas standard", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // Slow the graph API so the empty first render is observable (issue #102): the canvas label
  // reads "0 nodes · 0 relationships" before data arrives and must not count as ready.
  await page.route("**/v1/graph/projects/*/query*", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 1000));
    await route.continue();
  });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText(/[1-9]\d* nodes/);
  const view = () =>
    page.evaluate(() => {
      const cy = (
        document.querySelector(".graph-canvas") as {
          _cyreg?: { cy?: { zoom(): number; pan(): { x: number; y: number } } };
        } | null
      )?._cyreg?.cy;
      return cy ? { zoom: cy.zoom(), pan: cy.pan() } : null;
    });
  const zoomGroup = page.getByRole("group", { name: "Zoom" });
  await zoomGroup.getByRole("button", { name: /reset to 100%/ }).click();
  await expect.poll(async () => (await view())?.zoom).toBeCloseTo(1, 2);
  await expect(zoomGroup).toContainText("100%");
  const box = await page.locator(".graph-canvas").boundingBox();
  if (!box) throw new Error("no canvas");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  // The wheel zooms at the pointer (owner preference 2026-11-05); it never scrolls the view.
  await page.mouse.wheel(0, -120);
  await expect.poll(async () => (await view())?.zoom).toBeGreaterThan(1.2);
  await page.mouse.wheel(0, 120);
  await expect.poll(async () => (await view())?.zoom).toBeCloseTo(1, 2);
  // Pinch arrives as Ctrl + wheel and zooms the same way.
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -120);
  await page.keyboard.up("Control");
  await expect.poll(async () => (await view())?.zoom).toBeGreaterThan(1.2);
  // A trackpad two-finger swipe (pixel deltas with a horizontal part) pans instead of zooming.
  await page.waitForTimeout(200);
  const before = await view();
  await page.mouse.wheel(40, 30);
  await expect.poll(async () => (await view())?.pan.x).toBeCloseTo((before?.pan.x ?? 0) - 40, 0);
  expect((await view())?.pan.y).toBeCloseTo((before?.pan.y ?? 0) - 30, 0);
  expect((await view())?.zoom).toBeCloseTo(before?.zoom ?? 1, 3);
  // Dragging with the middle (wheel) button moves the view, as on the whiteboard.
  const panned = await view();
  await page.mouse.down({ button: "middle" });
  await page.mouse.move(box.x + box.width / 2 + 120, box.y + box.height / 2 + 60, { steps: 6 });
  await page.mouse.up({ button: "middle" });
  const after = await view();
  expect((after?.pan.x ?? 0) - (panned?.pan.x ?? 0)).toBeCloseTo(120, 0);
  expect((after?.pan.y ?? 0) - (panned?.pan.y ?? 0)).toBeCloseTo(60, 0);
  expect(after?.zoom).toBeCloseTo(panned?.zoom ?? 1, 3);
  await zoomGroup.getByRole("button", { name: "Zoom out" }).click();
  await zoomGroup.getByRole("button", { name: "Zoom in" }).click();
  // The standard keys on the focused canvas: Ctrl + 0 resets, Shift + 1 fits.
  await page.locator(".graph-canvas").focus();
  await page.keyboard.press("Control+0");
  await expect.poll(async () => (await view())?.zoom).toBeCloseTo(1, 2);
  await page.keyboard.press("Shift+Digit1");
  await expect(zoomGroup.getByRole("button", { name: "Fit", exact: true })).toBeVisible();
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

// Owner report (2026-11-04, real project): nodes with no relationships and small separate
// groups were packed into rows under the main graph. They must float with everything else:
// no row of four or more cards, and the view opens on the whole graph. Runs after the
// larger-graph test, so the fixture also has a 60-node chain.
test("unconnected nodes never line up in rows", async ({ page }) => {
  const loners = Array.from({ length: 30 }, () => ({
    type: "question",
    title: `Unconnected question ${newId()}`,
    provenance,
  }));
  const applied = await service.submitContribution(principal, project, {
    contributionId: newId(),
    nodes: loners,
  });
  expect(applied.status).toBe("applied");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/");
  await expect(page.locator(".graph-canvas-label")).toContainText(/^9\d nodes/, {
    timeout: 10000,
  });
  const layout = async () =>
    page.evaluate(() => {
      const cy = (
        document.querySelector(".graph-canvas") as {
          _cyreg?: {
            cy?: {
              nodes(): { position(): { x: number; y: number } }[];
              zoom(): number;
              extent(): { x1: number; y1: number; x2: number; y2: number };
              elements(): { boundingBox(): { x1: number; y1: number; x2: number; y2: number } };
            };
          };
        } | null
      )?._cyreg?.cy;
      if (!cy) return null;
      const ys = cy.nodes().map((n) => Math.round(n.position().y));
      const counts = new Map<number, number>();
      for (const y of ys) counts.set(y, (counts.get(y) ?? 0) + 1);
      const box = cy.elements().boundingBox();
      const view = cy.extent();
      return {
        nodes: ys.length,
        biggestRow: Math.max(...counts.values()),
        // The whole graph is in view on open (overview first).
        fits:
          box.x1 >= view.x1 - 1 &&
          box.x2 <= view.x2 + 1 &&
          box.y1 >= view.y1 - 1 &&
          box.y2 <= view.y2 + 1,
      };
    });
  await expect.poll(async () => (await layout())?.nodes, { timeout: 10000 }).toBeGreaterThan(90);
  const result = await layout();
  expect(result?.biggestRow).toBeLessThan(4);
  expect(result?.fits).toBe(true);
  await page.screenshot({ path: "test-results/graph-loners-layout.png" });
});
