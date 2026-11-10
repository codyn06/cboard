import { expect, test, type Page } from "@playwright/test";
import { PROJECT, startBoardsStack, type BoardsStack } from "./boards-stack.js";

/**
 * #35: the production bundle under the hosted Content-Security-Policy (static handler with
 * hosted headers) opens a board, syncs, draws and types text with no unexpected CSP violation.
 * 'unsafe-eval' is NOT needed. Two violations are expected and benign:
 *  - zod feature-detects eval with `Function("")` inside try/catch and falls back to its
 *    non-JIT path (script-src, blockedURI "eval");
 *  - Excalidraw builds each FontFace with the self-hosted URL first and an esm.sh CDN URL as a
 *    fallback; Chrome reports the fallback URL as blocked by font-src when the face is created,
 *    but never requests it because the self-hosted file loads (asserted below).
 */
let stack: BoardsStack;

test.beforeAll(async () => {
  // Includes a production `vite build` of apps/web.
  test.setTimeout(180_000);
  stack = await startBoardsStack("hosted");
});
test.afterAll(async () => {
  await stack.close();
});

declare global {
  interface Window {
    __csp?: { directive: string; blocked: string; source: string }[];
  }
}

const EXCALIDRAW_FALLBACK = "https://esm.sh/@excalidraw/excalidraw@";

async function canvasPoint(page: Page) {
  const box = await page.locator("canvas.interactive").boundingBox();
  if (!box) throw new Error("no canvas");
  return { x: box.x + box.width / 2 - 100, y: box.y + box.height / 2 - 60 };
}

async function drawRectangle(page: Page) {
  await page.locator('label:has([data-testid="toolbar-rectangle"])').click();
  const { x, y } = await canvasPoint(page);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 80, y + 50, { steps: 5 });
  await page.mouse.move(x + 160, y + 100, { steps: 5 });
  await page.mouse.up();
}

test("a board opens, draws and types under the hosted CSP", async ({ browser }) => {
  const context = await browser.newContext({
    baseURL: stack.webOrigin,
    viewport: { width: 1440, height: 900 },
  });
  await stack.as(context, "editor-a");
  const page = await context.newPage();
  const problems: string[] = [];
  const requested: string[] = [];
  page.on("console", (message) => {
    const text = message.text();
    const where = message.location().url;
    // Blocked-by-CSP loads of Excalidraw's esm.sh fallback fonts (see the header comment), the
    // fake server's missing sign-in config route, the zod eval probe, and Chromium's default-off
    // `unload` policy (Chrome's unload deprecation, not our headers) reported for Excalidraw's
    // unload listener in this app's own bundle; the listener simply does not run.
    const expected =
      (text.startsWith("Permissions policy violation: unload is not allowed") &&
        where.startsWith(`${stack.webOrigin}/assets/`)) ||
      (text.startsWith(`Loading the font '${EXCALIDRAW_FALLBACK}`) && text.includes("font-src")) ||
      (text.startsWith("Failed to load resource") &&
        text.includes("ERR_BLOCKED_BY_CSP") &&
        where.startsWith(EXCALIDRAW_FALLBACK)) ||
      (text.startsWith("Failed to load resource") && where.endsWith("/v1/auth/config")) ||
      (text.includes("Refused to evaluate a string as JavaScript") && text.includes("script-src"));
    if (message.type() === "error" && !expected) problems.push(`console: ${text} (${where})`);
  });
  page.on("pageerror", (error) => problems.push(`pageerror: ${error.message}`));
  page.on("response", (response) => {
    // The fake board server has no sign-in config route (the real one answers it).
    if (response.status() === 404 && !response.url().endsWith("/v1/auth/config"))
      problems.push(`404: ${response.url()}`);
    if (response.url().includes("/fonts/"))
      requested.push(`${String(response.status())} ${response.url()}`);
  });
  await page.addInitScript(() => {
    window.__csp = [];
    document.addEventListener("securitypolicyviolation", (event) => {
      window.__csp?.push({
        directive: event.violatedDirective,
        blocked: event.blockedURI,
        source: event.sourceFile,
      });
    });
  });
  const response = await page.goto(`/projects/${PROJECT}/boards/h-sketch`);
  const csp = (await response?.headerValue("content-security-policy")) ?? "";
  expect(csp).toContain("script-src 'self' 'wasm-unsafe-eval'");
  expect(csp).not.toContain("'unsafe-eval'");
  await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
  await drawRectangle(page);
  await expect
    .poll(() => stack.fake.ops().filter((o) => o.user === "editor-a").length)
    .toBeGreaterThan(0);

  // Text needs a self-hosted font file: it must load from this origin.
  await page.locator('label:has([data-testid="toolbar-text"])').click();
  const { x, y } = await canvasPoint(page);
  await page.mouse.click(x, y + 200);
  await page.keyboard.type("hello");
  await page.keyboard.press("Escape");
  await expect.poll(() => requested.some((r) => r.startsWith("200 http://127.0.0.1"))).toBe(true);
  // Let late loads (workers, lazy chunks) finish before reading the violation list.
  await page.waitForTimeout(500);

  const violations = await page.evaluate(() => window.__csp ?? []);
  const evalProbes = violations.filter(
    (v) => v.directive.startsWith("script-src") && v.blocked === "eval",
  );
  // zod runs its eval probe once (cached), from one of this app's own bundles. Read that bundle
  // to prove the violation is the probe: `Function("")` guarded by zod's `jitless` switch.
  expect(evalProbes.length).toBeLessThanOrEqual(1);
  for (const probe of evalProbes) {
    expect(probe.source.startsWith(`${stack.webOrigin}/assets/`)).toBe(true);
    const bundle = await (await page.request.get(probe.source)).text();
    expect(bundle).toMatch(/jitless[\s\S]{0,200}Function\(``\)/);
  }
  const unexpected = violations.filter(
    (v) =>
      !evalProbes.includes(v) &&
      !(v.directive.startsWith("font-src") && v.blocked.startsWith(EXCALIDRAW_FALLBACK)),
  );
  expect(unexpected).toEqual([]);
  expect(requested.filter((r) => !r.startsWith("200 http://127.0.0.1"))).toEqual([]);
  expect(problems).toEqual([]);
  await context.close();
});
