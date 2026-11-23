import { defineConfig, devices } from "@playwright/test";
import { resolve } from "node:path";

/** Every prototype runs the same shared contracts against its own dev server. */
function portFrom(name: string, fallback: number): number {
  const raw = process.env[name];
  if (raw === undefined || raw === "") return fallback;
  const port = Number(raw);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`${name} must be a TCP port, got "${raw}"`);
  }
  return port;
}

/**
 * Ports come from CBOARD_PORT_A (excalidraw, default 5274) and CBOARD_PORT_B (custom-board,
 * default 5275). 5174 belongs to a user server and is never used here.
 */
export const APPS = {
  excalidraw: { port: portFrom("CBOARD_PORT_A", 5274), root: "prototypes/excalidraw" },
  "custom-board": {
    port: portFrom("CBOARD_PORT_B", 5275),
    root: "prototypes/custom-board",
  },
} as const;

/** INK_APPS=excalidraw (comma list) limits which dev servers start; default is all apps. */
const selected = Object.entries(APPS).filter(
  ([name]) => !process.env["INK_APPS"] || process.env["INK_APPS"].split(",").includes(name),
);

export default defineConfig({
  testDir: ".",
  testMatch: "*.spec.ts",
  fullyParallel: false,
  workers: 1,
  timeout: 60_000,
  reporter: [["list"]],
  // Identical viewport and devicePixelRatio for every prototype (correction 10).
  use: {
    ...devices["Desktop Chrome"],
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
    // Keep API/event diagnostics on failure without snapshot/screenshot overhead in perf runs.
    trace: { mode: "retain-on-failure", snapshots: false, screenshots: false, sources: false },
  },
  // Each project runs only its own spec; shared contracts (ink, input, IndexedDB, perf) are
  // registered from inside each spec so they run under every project. Check with --list.
  // ink-recovery has its own spec, runs against the custom-board server and needs a database
  // (npm run test:browser:isolated); no other project matches that spec, so it runs once.
  projects: [
    ...selected.map(([name, app]) => ({
      name,
      testMatch: `${name}.spec.ts`,
      use: { baseURL: `http://localhost:${String(app.port)}` },
    })),
    ...(selected.some(([name]) => name === "custom-board")
      ? [
          {
            name: "ink-recovery",
            testMatch: "ink-recovery.spec.ts",
            use: { baseURL: `http://localhost:${String(APPS["custom-board"].port)}` },
          },
        ]
      : []),
    // Starts its own API, database connection and apps/web server inside the spec
    // (web-server.ts). Needs the CBOARD_PG_* variables from test:browser:isolated; fails without.
    { name: "web", testMatch: "web-evidence.spec.ts" },
    { name: "graph", testMatch: "graph.spec.ts" },
    // Dark mode: preference, OS following, restyled graph, axe in both themes (needs the database).
    { name: "theme", testMatch: "theme.spec.ts" },
    // #148 documents web UI against its own seeded database and apps/web server.
    { name: "documents", testMatch: "documents.spec.ts" },
    // #29 sign-in and sharing with a stubbed Supabase issuer (needs the database, like web).
    { name: "auth", testMatch: "auth.spec.ts" },
    // Journal web UI (human and AI journals) against its own seeded database.
    { name: "journal", testMatch: "journal.spec.ts" },
    // Publish gate (#192): node visibility toggle in the graph details panel.
    { name: "node-public", testMatch: "node-public.spec.ts" },
    { name: "device", testMatch: "device.spec.ts" },
    // #34 OAuth consent page with a stubbed Supabase OAuth server (needs the database).
    { name: "oauth-consent", testMatch: "oauth-consent.spec.ts" },
    // #92 project archive, restore and delete in the web app (needs the database, like auth).
    { name: "lifecycle", testMatch: "lifecycle.spec.ts" },
    // Settings dialog: theme, display name, project rename and visibility (needs the database).
    { name: "settings", testMatch: "settings.spec.ts" },
    // T5 boards against the in-process fake board server (board-fake-server.ts); no database.
    { name: "boards", testMatch: "boards.spec.ts" },
    // #35 production bundle under the hosted Content-Security-Policy; builds apps/web, no database.
    { name: "csp", testMatch: "csp.spec.ts" },
    // Canvas gate and sync measurements (production build); writes test-results/perf/.
    { name: "boards-perf", testMatch: "boards-perf.spec.ts" },
  ],
  webServer: selected.map(([, app]) => ({
    cwd: resolve(import.meta.dirname, "../.."),
    command: `node tests/browser/serve.js ${app.root} ${String(app.port)}`,
    port: app.port,
    reuseExistingServer: false,
    timeout: 120_000,
  })),
});
