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
import {
  ContributionService,
  GraphReader,
  serialiseDocument,
  type MarkdownCitation,
} from "@cboard/graph";
import { createGraphHandler } from "@cboard/mcp";
import { createServer } from "../../apps/server/dist/index.js";
import { webServerEnv, WEB_PORT } from "./web-server.js";

// Documents web UI (#148 T03): navbar and URLs, outline, citation panel by keyboard, stale banner,
// empty state, raw listing, Markdown export, mobile drawer, print.
let admin: pg.Pool, owner: pg.Pool, runtime: pg.Pool, api: Server, vite: ViteDevServer;
const database = `cboard_documents_browser_${randomBytes(6).toString("hex")}`;
const project = newId(),
  user = newId(),
  agent = newId(),
  grant = newId();
const web = `http://127.0.0.1:${String(WEB_PORT)}`;
const provenance = [{ kind: "url", ref: "https://example.org/documents-ui" }];
const ids = { overview: "", decisions: "", sub: "" };
let reader: GraphReader;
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
  await owner.query("INSERT INTO projects VALUES($1,'Documents fixture','public',$2)", [
    project,
    user,
  ]);
  await owner.query("INSERT INTO project_members VALUES($1,$2,'owner',NULL)", [project, user]);
  await owner.query("INSERT INTO workspace_members VALUES($1,$2,'human',NULL)", [project, user]);
  await owner.query("INSERT INTO agent_clients VALUES($1,$2,'documents fixture agent')", [
    agent,
    user,
  ]);
  await owner.query(
    "INSERT INTO agent_grants VALUES($1,$2,$3,$4,ARRAY['graph:read','graph:contribute','graph:context'],NULL)",
    [grant, agent, project, user],
  );
  const token = await issueAccessToken(owner, grant, new Date(Date.now() + 3600000));
  const access = new AccessService(runtime);
  const principal = await access.authenticate(`Bearer ${token.token}`);
  const service = new ContributionService(runtime, access);
  reader = new GraphReader(runtime, access);
  const submit = async (c: Record<string, unknown>) => {
    // Publish gate (#192): mark every fixture node public so anonymous readers see it.
    const nodes = (c["nodes"] as Record<string, unknown>[] | undefined)?.map((n) => ({
      public: true,
      ...n,
    }));
    const r = await service.submitContribution(principal, project, {
      contributionId: newId(),
      ...c,
      nodes,
    });
    expect(r.status).toBe("applied");
    return r;
  };
  const k = await submit({
    nodes: [
      { type: "claim", title: "Boards stay human-owned", body: "a", provenance },
      { type: "claim", title: "Sync is eventually consistent", body: "b", provenance },
    ],
  });
  const [a, b] = k.nodeIds as [string, string];
  const page = async (
    title: string,
    body: string,
    properties: Record<string, unknown>,
    cited: string[],
    parent?: string,
  ) => {
    const r = await submit({
      nodes: [
        {
          ref: "p",
          type: "document_page",
          title,
          body,
          properties: { document: "prd", ...properties },
          provenance,
        },
      ],
      edges: [
        ...cited.map((to) => ({ type: "derived_from", from: "p", to, provenance })),
        ...(parent ? [{ type: "part_of", from: "p", to: parent, provenance }] : []),
      ],
    });
    return r.nodeIds[0] as string;
  };
  ids.overview = await page(
    "Overview",
    `Intro with a citation [[cite:${a}]].\n\n## Scope\n\nWhat is in.\n\n### Boundaries\n\nWhat is out <b id="raw-html">raw</b>.\n\n## Next steps\n\nThe end.`,
    { order: 1, overview: true },
    [a],
  );
  ids.decisions = await page(
    "Decisions",
    `## First decision\n\nBecause of sync [[cite:${b}]].`,
    { order: 2 },
    [b],
  );
  ids.sub = await page(
    "Sub decision",
    `## Detail\n\nMore on sync [[cite:${b}]].`,
    { order: 1 },
    [b],
    ids.decisions,
  );
  // Revising a cited node after the page was written makes the page stale.
  await submit({
    revisions: [
      {
        nodeId: b,
        expectedRevision: 1,
        title: "Sync is eventually consistent (revised)",
        provenance,
      },
    ],
  });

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

const docUrl = (path = "") => `/projects/${project}/docs${path}`;
const navbar = (page: Page) => page.getByRole("navigation", { name: "Documents" });

test("navbar, URLs, outline, last-written line and prev/next", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl("/prd"));
  const main = page.locator("main");
  // The default page is the overview; the old /docs/:kind URL keeps working.
  await expect(main.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(main.getByRole("heading", { level: 1 })).toHaveCount(1);
  await expect(navbar(page).getByRole("link", { name: "Overview" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  await expect(page.getByText(/^Written \d{4}-\d{2}-\d{2} · graph revision \d+$/)).toBeVisible();
  // PRD carries a stale page, so its link also reads "(may be out of date)".
  for (const name of ["PRD", "Research", "Plan", "Handoff"])
    await expect(
      navbar(page)
        .getByRole("link", { name: new RegExp(`^${name}`) })
        .first(),
    ).toBeVisible();
  // Nested pages show under their parent.
  await expect(navbar(page).getByRole("link", { name: "Sub decision" })).toBeVisible();

  const outline = page.getByRole("navigation", { name: "On this page" });
  await expect(outline.getByRole("link")).toHaveText(["Scope", "Boundaries", "Next steps"]);
  await outline.getByRole("link", { name: "Next steps" }).click();
  await expect(main.getByRole("heading", { level: 2, name: "Next steps" })).toBeInViewport();

  // Raw HTML in a page never becomes an element.
  await expect(page.locator("#raw-html")).toHaveCount(0);

  await navbar(page).getByRole("link", { name: "Decisions" }).click();
  await expect(page).toHaveURL(docUrl(`/prd/${ids.decisions}`));
  await expect(main.getByRole("heading", { level: 1, name: "Decisions" })).toBeVisible();
  await expect(navbar(page).getByRole("link", { name: /^Decisions/ })).toHaveAttribute(
    "aria-current",
    "page",
  );
  const pager = page.getByRole("navigation", { name: "Page navigation" });
  await expect(pager.getByRole("link", { name: /Previous\s*Overview/ })).toBeVisible();
  await pager.getByRole("link", { name: /Next\s*Sub decision/ }).click();
  await expect(page).toHaveURL(docUrl(`/prd/${ids.sub}`));
  await page.goBack();
  await expect(page).toHaveURL(docUrl(`/prd/${ids.decisions}`));
});

test("stale banner lists the changed sources", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl(`/prd/${ids.decisions}`));
  const summary = page.getByText(
    "May be out of date: 1 source changed since this page was written",
  );
  await expect(summary).toBeVisible();
  await summary.click();
  await expect(page.getByRole("note")).toContainText("Sync is eventually consistent (revised)");
  await expect(
    navbar(page)
      .getByRole("link", { name: /Decisions/ })
      .first(),
  ).toContainText("may be out of date");
  await page.goto(docUrl("/prd"));
  await expect(page.getByText(/May be out of date/)).toHaveCount(0);
});

test("citation panel opens by keyboard, closes with Escape and returns focus", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl("/prd"));
  // One citation in the overview body: one marker.
  const marker = page.getByRole("button", { name: /^Citation \d+$/ });
  await expect(marker).toHaveCount(1);
  await marker.focus();
  await page.keyboard.press("Enter");
  const panel = page.getByRole("complementary", { name: "Citation" });
  await expect(panel).toBeVisible();
  await expect(panel).toContainText("Boards stay human-owned");
  await expect(panel).toContainText("claim");
  await expect(panel).toContainText("https://example.org/documents-ui");
  await expect(panel.getByRole("link", { name: "Open in graph" })).toHaveAttribute(
    "href",
    /\/graph\?node=/,
  );
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  await expect(marker).toBeFocused();
});

test("empty document shows the prompt; the raw listing toggles", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl("/research"));
  await expect(page.getByRole("heading", { level: 1, name: "No document yet" })).toBeVisible();
  const prompt = page.locator(".doc-prompt");
  await expect(prompt).toContainText("Write the Research document for this cboard project");
  await expect(prompt).toContainText("[[cite:<id>]]");
  await page.getByRole("button", { name: "Copy prompt" }).click();
  await expect(page.getByRole("status")).toHaveText("Copied");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
    (await prompt.textContent()) ?? "",
  );
  const toggle = page.getByRole("button", { name: "Raw graph listing" });
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".graph-document")).toContainText("Structurally checked");
  await toggle.click();
  await expect(page.getByRole("heading", { level: 1, name: "No document yet" })).toBeVisible();
});

test("export downloads the whole document exactly as the serialiser writes it", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl("/prd"));
  const { document } = await reader.documentPages({ kind: "anonymous" }, project, "prd");
  if (!document) throw new Error("fixture document missing");
  const citations = new Map<string, MarkdownCitation>();
  for (const p of document.pages)
    for (const c of p.citations)
      citations.set(c.nodeId.toLowerCase(), { title: c.title, sources: c.sources });
  const expected = serialiseDocument({
    title: document.title,
    citations,
    pages: document.pages.map((p) => ({ title: p.title, body: p.body, level: p.parentId ? 3 : 2 })),
  });
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export Markdown" }).click();
  const file = await download;
  expect(file.suggestedFilename()).toBe("cboard-prd.md");
  const buffers: Buffer[] = [];
  for await (const chunk of await file.createReadStream())
    buffers.push(Buffer.from(chunk as Uint8Array));
  const text = Buffer.concat(buffers).toString("utf8");
  expect(text).toBe(expected);
  expect(text).toContain("[^1]");
  expect(text).toContain("Sub decision");
});

test("print hides navigation and lists citations as footnotes", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(docUrl("/prd"));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.emulateMedia({ media: "print" });
  await expect(navbar(page)).toBeHidden();
  await expect(page.getByRole("button", { name: "Export Markdown" })).toBeHidden();
  await expect(page.locator(".doc-print-citations")).toBeVisible();
  await expect(page.locator(".doc-print-citations")).toContainText("Boards stay human-owned");
});

test("phone: Contents drawer with focus handling, bottom-sheet citations, no overflow", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(docUrl("/prd"));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(navbar(page)).toBeHidden();
  const contents = page.getByRole("button", { name: "Contents", exact: true });
  expect((await contents.boundingBox())?.height).toBeGreaterThanOrEqual(44);
  await contents.click();
  const drawer = page.getByRole("dialog", { name: "Contents" });
  await expect(drawer).toBeVisible();
  await expect(navbar(page)).toBeVisible();
  await expect(page.getByRole("button", { name: "Close contents" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(drawer).toHaveCount(0);
  await expect(contents).toBeFocused();

  await contents.click();
  await navbar(page).getByRole("link", { name: "Decisions" }).click();
  await expect(page).toHaveURL(docUrl(`/prd/${ids.decisions}`));
  await expect(navbar(page)).toBeHidden();

  await page.goto(docUrl("/prd"));
  const marker = page.getByRole("button", { name: "Citation 1" });
  await marker.focus();
  await page.keyboard.press("Enter");
  const sheet = page.getByRole("dialog", { name: "Boards stay human-owned" });
  await expect(sheet).toBeVisible();
  await expect(page.getByRole("button", { name: "Close", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(marker).toBeFocused();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(
    true,
  );
});
