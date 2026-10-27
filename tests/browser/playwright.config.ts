import { defineConfig, devices } from "@playwright/test";

/** Both prototypes run the same ink contract (ink-contract.ts) against their own dev server. */
export const APPS = {
  tldraw: { port: 5173, workspace: "@cboard/proto-tldraw" },
  excalidraw: { port: 5174, workspace: "@cboard/proto-excalidraw" },
} as const;

/** INK_APPS=tldraw (comma list) limits which dev servers start; default is all apps. */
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
  use: { ...devices["Desktop Chrome"], viewport: { width: 1280, height: 800 } },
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
