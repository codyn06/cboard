import { defineConfig, devices } from "@playwright/test";

/** Every prototype runs the same shared contracts against its own dev server. */
export const APPS = {
  excalidraw: { port: 5174, workspace: "@cboard/proto-excalidraw" },
  "custom-board": { port: 5175, workspace: "@cboard/proto-custom-board" },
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
  },
  // Each project runs only its own spec; shared contracts (ink, input, IndexedDB, perf) are
  // registered from inside each spec so they run under every project. Check with --list.
  projects: selected.map(([name, app]) => ({
    name,
    testMatch: `${name}.spec.ts`,
    use: { baseURL: `http://localhost:${String(app.port)}` },
  })),
  webServer: selected.map(([, app]) => ({
    command: `npm run dev -w ${app.workspace}`,
    port: app.port,
    reuseExistingServer: false,
    timeout: 120_000,
  })),
});
