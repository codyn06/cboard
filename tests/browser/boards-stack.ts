import { mkdtempSync, rmSync } from "node:fs";
import { createServer as createHttpServer, request as httpRequest } from "node:http";
import { connect } from "node:net";
import { HOSTED_HEADERS, createStaticHandler } from "@cboard/server";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { BrowserContext } from "@playwright/test";
import { build, createServer, preview } from "vite";
import { startFakeBoardServer, type FakeBoard, type FakeServer } from "./board-fake-server.js";

/**
 * apps/web (with its real vite.config.ts: font plugin, /ws proxy) in front of the fake board
 * server. `dev` is the Vite dev server; `preview` builds the production bundle first, which the
 * canvas perf gate uses so Excalidraw runs its production build. Ports never touch the owner's
 * dev server (5393/5394): CBOARD_BOARDS_WEB_PORT (default 5493) and CBOARD_BOARDS_PERF_PORT
 * (default 5495); the fake API listens on an ephemeral port.
 */
export const PROJECT = "p-alpha";
export const PUBLIC_PROJECT = "p-public";
export const BOARDS: FakeBoard[] = [
  { id: "h-sketch", projectId: PROJECT, surface: "human", name: "Sketches", sourceBoardIds: null },
  { id: "h-plan", projectId: PROJECT, surface: "human", name: "Planning", sourceBoardIds: null },
  {
    id: "ai-summary",
    projectId: PROJECT,
    surface: "ai",
    name: "AI summary",
    sourceBoardIds: ["h-sketch", "h-plan"],
  },
  { id: "h-offline", projectId: PROJECT, surface: "human", name: "Offline", sourceBoardIds: null },
  {
    id: "h-ratelimit",
    projectId: PROJECT,
    surface: "human",
    name: "Rate limit",
    sourceBoardIds: null,
  },
  { id: "h-stale", projectId: PROJECT, surface: "human", name: "Stale", sourceBoardIds: null },
  { id: "h-embed", projectId: PROJECT, surface: "human", name: "Embed", sourceBoardIds: null },
  { id: "h-images", projectId: PROJECT, surface: "human", name: "Images", sourceBoardIds: null },
  { id: "h-big", projectId: PROJECT, surface: "human", name: "Big board", sourceBoardIds: null },
  ...["perf-500", "perf-2000-offscreen", "perf-2000-dense", "sync"].map((name): FakeBoard => ({
    id: `h-${name}`,
    projectId: PROJECT,
    surface: "human",
    name,
    sourceBoardIds: null,
  })),
  {
    id: "h-public",
    projectId: PUBLIC_PROJECT,
    surface: "human",
    name: "Public board",
    sourceBoardIds: null,
  },
];

function port(name: string, fallback: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw === "") return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > 65535 || value === 5393 || value === 5394)
    throw new Error(`${name} must be a free TCP port other than 5393/5394, got "${raw}"`);
  return value;
}

export interface BoardsStack {
  webOrigin: string;
  fake: FakeServer;
  as(context: BrowserContext, user: string | null): Promise<void>;
  close(): Promise<void>;
}

const webRoot = fileURLToPath(new URL("../../apps/web", import.meta.url));

/**
 * `hosted`: the production bundle behind the server's own static handler with hosted security
 * headers (HSTS, CSP on HTML), the way Render serves it. `/v1`, `/mcp` and `/ws` go to the fake
 * board server through a plain proxy. Used by the CSP spec (CBOARD_BOARDS_CSP_PORT, default 5496).
 */
export async function startBoardsStack(kind: "dev" | "preview" | "hosted"): Promise<BoardsStack> {
  const webPort =
    kind === "dev"
      ? port("CBOARD_BOARDS_WEB_PORT", 5493)
      : kind === "preview"
        ? port("CBOARD_BOARDS_PERF_PORT", 5495)
        : port("CBOARD_BOARDS_CSP_PORT", 5496);
  const webOrigin = `http://127.0.0.1:${String(webPort)}`;
  const fake = await startFakeBoardServer({
    boards: BOARDS,
    publicProjects: [PUBLIC_PROJECT],
    projectTitles: { [PROJECT]: "Alpha project", [PUBLIC_PROJECT]: "Public project" },
    allowedOrigins: () => [webOrigin],
  });
  fake.setRole("editor-a", PROJECT, "edit");
  fake.setRole("editor-b", PROJECT, "edit");
  fake.setRole("viewer", PROJECT, "read");
  const proxy = {
    "/v1": fake.origin,
    "/mcp": fake.origin,
    "/ws": { target: fake.origin, ws: true },
  };
  const configFile = join(webRoot, "vite.config.ts");
  let server: { close(): Promise<unknown> };
  let outDir: string | null = null;
  if (kind === "hosted") {
    outDir = mkdtempSync(join(tmpdir(), "cboard-csp-build-"));
    delete process.env["VITE_CBOARD_TEST_HOOK"];
    try {
      await build({
        root: webRoot,
        configFile,
        logLevel: "warn",
        build: { outDir, emptyOutDir: true },
      });
    } catch (error) {
      // beforeAll failed, so afterAll's close() has nothing to clean: do it here.
      rmSync(outDir, { recursive: true, force: true });
      await fake.close();
      throw error;
    }
    const target = new URL(fake.origin);
    const web = createStaticHandler(outDir, {
      securityHeaders: true,
      connectSources: ["https://ref.supabase.co"],
    });
    const http = createHttpServer((req, res) => {
      void web(req, res).then((handled) => {
        if (handled) return;
        for (const [name, value] of Object.entries(HOSTED_HEADERS)) res.setHeader(name, value);
        const upstream = httpRequest(
          {
            host: target.hostname,
            port: target.port,
            path: req.url,
            method: req.method,
            headers: req.headers,
          },
          (answer) => {
            res.writeHead(answer.statusCode ?? 502, answer.headers);
            answer.pipe(res);
          },
        );
        upstream.on("error", () => res.writeHead(502).end());
        req.pipe(upstream);
      });
    });
    http.on("upgrade", (req, socket, head) => {
      const upstream = connect(Number(target.port), target.hostname, () => {
        const lines = Object.entries(req.headers).map(([k, v]) => `${k}: ${String(v)}`);
        upstream.write(
          `${req.method ?? "GET"} ${req.url ?? "/"} HTTP/1.1\r\n${lines.join("\r\n")}\r\n\r\n`,
        );
        upstream.write(head);
        upstream.pipe(socket);
        socket.pipe(upstream);
      });
      upstream.on("error", () => socket.destroy());
      socket.on("error", () => upstream.destroy());
    });
    await new Promise<void>((resolve) => http.listen(webPort, "127.0.0.1", resolve));
    server = {
      close: () =>
        new Promise<void>((resolve) => {
          http.closeAllConnections();
          http.close(() => {
            resolve();
          });
        }),
    };
  } else if (kind === "dev") {
    // Watcher and HMR off so a file save cannot reload the page in the middle of a test.
    const dev = await createServer({
      root: webRoot,
      configFile,
      logLevel: "warn",
      server: {
        host: "127.0.0.1",
        port: webPort,
        strictPort: true,
        watch: null,
        hmr: false,
        proxy,
      },
    });
    await dev.listen();
    server = dev;
  } else {
    outDir = mkdtempSync(join(tmpdir(), "cboard-boards-build-"));
    // Perf and sync measurements need window.__cboardBoard, which a normal build omits.
    process.env["VITE_CBOARD_TEST_HOOK"] = "1";
    await build({
      root: webRoot,
      configFile,
      logLevel: "warn",
      build: { outDir, emptyOutDir: true },
    });
    server = await preview({
      root: webRoot,
      configFile,
      logLevel: "warn",
      build: { outDir },
      preview: { host: "127.0.0.1", port: webPort, strictPort: true, proxy },
    });
  }
  return {
    webOrigin,
    fake,
    async as(context, user) {
      await context.clearCookies();
      if (user !== null)
        await context.addCookies([{ name: "fake_user", value: user, url: webOrigin }]);
    },
    async close() {
      await server.close();
      await fake.close();
      if (outDir) rmSync(outDir, { recursive: true, force: true });
    },
  };
}
