import { defineConfig, devices } from "@playwright/test";

/** Both prototypes run the same ink contract (ink-contract.ts) against their own dev server. */
export const APPS = {
  tldraw: { port: 5173, workspace: "@cboard/proto-tldraw" },
  excalidraw: { port: 5174, workspace: "@cboard/proto-excalidraw" },
} as const;

export default defineConfig({
  testDir: ".",
  testMatch: "*.spec.ts",
  fullyParallel: false,
  workers: 1,
  timeout: 60_000,
  reporter: [["list"]],
  use: { ...devices["Desktop Chrome"], viewport: { width: 1280, height: 800 } },
  projects: Object.entries(APPS).map(([name, app]) => ({
    name,
    testMatch: `${name}.spec.ts`,
    use: { baseURL: `http://localhost:${String(app.port)}` },
  })),
  webServer: Object.values(APPS).map((app) => ({
    command: `npm run dev -w ${app.workspace}`,
    port: app.port,
    reuseExistingServer: false,
    timeout: 120_000,
  })),
});
