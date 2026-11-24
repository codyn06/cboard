import type {} from "./board-hook.js";
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { LIMITS } from "@cboard/board-protocol";
import { shapeGrid } from "./board-fake-server.js";
import { PROJECT, startBoardsStack, type BoardsStack } from "./boards-stack.js";

/**
 * T5 board UI against the fake board server (board-fake-server.ts): two-context sync,
 * read-only viewers and permission pushes, image upload, layouts, keyboard reach, axe. The
 * real sync server (T4) replaces the fake at integration.
 */
let stack: BoardsStack;

test.beforeAll(async () => {
  stack = await startBoardsStack("dev");
});
test.afterAll(async () => {
  await stack.close();
});

const boardUrl = (boardId: string) => `/projects/${PROJECT}/boards/${boardId}`;

async function openAs(browser: Browser, user: string | null, boardId: string) {
  const context = await browser.newContext({
    baseURL: stack.webOrigin,
    viewport: { width: 1440, height: 900 },
  });
  await stack.as(context, user);
  const page = await context.newPage();
  // Fonts and everything else come from the app's origin; record anything that does not.
  const external: string[] = [];
  await page.route(
    (url) => url.hostname !== "127.0.0.1" && url.hostname !== "localhost",
    async (route) => {
      external.push(route.request().url());
      await route.abort();
    },
  );
  await page.goto(boardUrl(boardId));
  await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
  return { context, page, external };
}

const scene = (page: Page) =>
  page.evaluate(() =>
    (window.__cboardBoard?.api.getSceneElements() ?? []).map((e) => ({
      id: e.id,
      type: e.type,
      version: e.version,
    })),
  );

async function drawRectangle(page: Page, dx = 0) {
  await page.locator('label:has([data-testid="toolbar-rectangle"])').click();
  const canvas = page.locator("canvas.interactive");
  const box = await canvas.boundingBox();
  if (!box) throw new Error("no canvas");
  const x = box.x + box.width / 2 - 100 + dx;
  const y = box.y + box.height / 2 - 60;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 80, y + 50, { steps: 5 });
  await page.mouse.move(x + 160, y + 100, { steps: 5 });
  await page.mouse.up();
}

test("printing a board in dark mode drops Excalidraw's dark canvas filter", async ({ browser }) => {
  const context = await browser.newContext({ baseURL: stack.webOrigin });
  await context.addInitScript(() => {
    localStorage.setItem("cboard.theme", "dark");
  });
  await stack.as(context, "editor-a");
  const page = await context.newPage();
  await page.goto(boardUrl("h-sketch"));
  await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
  const filter = () =>
    page.evaluate(
      () =>
        getComputedStyle(document.querySelector(".excalidraw.theme--dark canvas") as Element)
          .filter,
    );
  // Excalidraw inverts its canvases with this filter for the dark theme; the print rule removes it.
  expect(await filter()).toContain("invert");
  await page.emulateMedia({ media: "print" });
  expect(await filter()).toBe("none");
  await context.close();
});

test.describe("boards: sync and permissions", () => {
  test("an edit in one context appears in the other", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-sketch");
    const b = await openAs(browser, "editor-b", "h-sketch");
    await expect(a.page.getByTestId("peer-count")).toHaveText("1");
    await drawRectangle(a.page);
    await expect
      .poll(async () => (await scene(b.page)).filter((e) => e.type === "rectangle").length)
      .toBe(1);
    const [fromA] = (await scene(a.page)).filter((e) => e.type === "rectangle");
    await expect
      .poll(async () => (await scene(b.page)).find((e) => e.id === fromA?.id)?.version)
      .toBe(fromA?.version);
    // B's copy is not echoed back as B's own edit.
    await b.page.waitForTimeout(300);
    expect(stack.fake.ops().filter((o) => o.user === "editor-b")).toHaveLength(0);
    // And B's edits reach A.
    await drawRectangle(b.page, 220);
    await expect
      .poll(async () => (await scene(a.page)).filter((e) => e.type === "rectangle").length)
      .toBe(2);
    expect(a.external).toEqual([]);
    expect(b.external).toEqual([]);
    await a.context.close();
    await b.context.close();
  });

  // Acceptance row 1: the peer's cursor reaches the other browser. Presence arrives as
  // Excalidraw collaborators with a pointer in scene coordinates, which Excalidraw draws.
  test("a peer's cursor appears in the other context", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-sketch");
    const b = await openAs(browser, "editor-b", "h-sketch");
    await expect(a.page.getByTestId("peer-count")).toHaveText("1");
    const box = await b.page.locator("canvas.interactive").boundingBox();
    if (!box) throw new Error("no canvas");
    const at = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    await b.page.mouse.move(at.x - 40, at.y - 40);
    await b.page.mouse.move(at.x, at.y, { steps: 5 });
    const bScene = await b.page.evaluate(({ x, y }) => {
      const s = window.__cboardBoard?.api.getAppState();
      const rect = document.querySelector("canvas.interactive")?.getBoundingClientRect();
      if (!s || !rect) throw new Error("no board");
      return {
        x: (x - rect.left) / s.zoom.value - s.scrollX,
        y: (y - rect.top) / s.zoom.value - s.scrollY,
      };
    }, at);
    const peerPointer = () =>
      a.page.evaluate(() => {
        const peers = [...(window.__cboardBoard?.api.getAppState().collaborators.values() ?? [])];
        return peers.find((p) => p.pointer)?.pointer ?? null;
      });
    // Presence is throttled, so earlier points of the move may arrive first; wait for the last.
    await expect
      .poll(async () => {
        const pointer = await peerPointer();
        return pointer
          ? Math.max(Math.abs(pointer.x - bScene.x), Math.abs(pointer.y - bScene.y))
          : Infinity;
      })
      .toBeLessThan(2);
    await a.context.close();
    await b.context.close();
  });

  test("a viewer cannot edit: read-only UI and no ops sent", async ({ browser }) => {
    const v = await openAs(browser, "viewer", "h-sketch");
    await expect(v.page.getByTestId("access-mode")).toHaveText("View only");
    await expect(v.page.locator(".excalidraw.excalidraw--view-mode")).toBeVisible();
    await expect(v.page.locator('[data-testid="toolbar-rectangle"]')).toHaveCount(0);
    const before = await scene(v.page);
    // Try anyway: tool shortcut, a drag and a delete-all.
    const box = await v.page.locator("canvas.interactive").boundingBox();
    if (!box) throw new Error("no canvas");
    await v.page.mouse.click(box.x + 200, box.y + 200);
    await v.page.keyboard.press("r");
    await v.page.mouse.move(box.x + 300, box.y + 300);
    await v.page.mouse.down();
    await v.page.mouse.move(box.x + 420, box.y + 380, { steps: 5 });
    await v.page.mouse.up();
    await v.page.keyboard.press("Control+a");
    await v.page.keyboard.press("Delete");
    await v.page.waitForTimeout(500);
    expect(await scene(v.page)).toEqual(before);
    expect(stack.fake.ops().filter((o) => o.user === "viewer")).toHaveLength(0);
    await v.context.close();
  });

  test("anonymous visitors read public boards only", async ({ browser }) => {
    const context = await browser.newContext({ baseURL: stack.webOrigin });
    const page = await context.newPage();
    await page.goto("/projects/p-public/boards");
    await expect(page).toHaveURL(/\/projects\/p-public\/boards\/h-public$/);
    await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
    await expect(page.getByTestId("access-mode")).toHaveText("View only");
    await expect(page.getByText("Viewing as a guest.")).toBeVisible();
    await page.goto(boardUrl("h-sketch"));
    await expect(page.getByRole("alert").first()).toContainText("Sign in");
    await context.close();
  });

  test("a perm push to read switches the UI to read-only, and back", async ({ browser }) => {
    const b = await openAs(browser, "editor-b", "h-plan");
    await expect(b.page.getByTestId("access-mode")).toHaveText("Can edit");
    stack.fake.setBoardMode("editor-b", "h-plan", "read");
    await expect(b.page.getByTestId("access-mode")).toHaveText("View only");
    await expect(b.page.locator(".excalidraw.excalidraw--view-mode")).toBeVisible();
    const opsBefore = stack.fake.ops().filter((o) => o.user === "editor-b").length;
    const box = await b.page.locator("canvas.interactive").boundingBox();
    if (!box) throw new Error("no canvas");
    await b.page.keyboard.press("r");
    await b.page.mouse.move(box.x + 300, box.y + 300);
    await b.page.mouse.down();
    await b.page.mouse.move(box.x + 420, box.y + 380, { steps: 5 });
    await b.page.mouse.up();
    await b.page.waitForTimeout(400);
    expect(stack.fake.ops().filter((o) => o.user === "editor-b")).toHaveLength(opsBefore);
    expect(await scene(b.page)).toEqual([]);
    stack.fake.setBoardMode("editor-b", "h-plan", "edit");
    await expect(b.page.getByTestId("access-mode")).toHaveText("Can edit");
    await drawRectangle(b.page);
    await expect.poll(() => stack.fake.elements("h-plan").length).toBe(1);
    await b.context.close();
  });

  test("unacknowledged and offline edits are sent after reconnect", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-offline");
    const unacked = () =>
      a.page.evaluate(() => window.__cboardBoard?.sync.currentStatus().unacked ?? -1);
    stack.fake.withholdAcks("editor-a", true);
    await drawRectangle(a.page);
    await expect.poll(() => stack.fake.elements("h-offline").length).toBe(1);
    await expect.poll(unacked).toBeGreaterThan(0);
    stack.fake.withholdAcks("editor-a", false);
    stack.fake.disconnect("editor-a");
    await expect.poll(unacked).toBe(0);
    await expect(a.page.getByTestId("connection")).toHaveText("Live");

    stack.fake.block("editor-a", true);
    stack.fake.disconnect("editor-a");
    await expect(a.page.getByTestId("connection")).toHaveText("Reconnecting…");
    await drawRectangle(a.page, 240);
    await a.page.waitForTimeout(300);
    expect(stack.fake.elements("h-offline")).toHaveLength(1);
    stack.fake.block("editor-a", false);
    await expect(a.page.getByTestId("connection")).toHaveText("Live", { timeout: 15_000 });
    await expect.poll(() => stack.fake.elements("h-offline").length).toBe(2);
    const local = await scene(a.page);
    const server = stack.fake.elements("h-offline");
    for (const el of local)
      expect(server.find((s) => s.id === el.id)?.version, el.id).toBe(el.version);
    await expect.poll(unacked).toBe(0);
    await a.context.close();
  });

  test("rate_limited rejections keep the local element and resend it", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-ratelimit");
    const hellosBefore = stack.fake.hellos();
    expect(hellosBefore).toBeGreaterThanOrEqual(1);
    stack.fake.rateLimitNext("editor-a", 1);
    await drawRectangle(a.page);
    // The first send is rejected with current: null; the element must not be deleted locally
    // and must reach the server on the retry.
    await expect.poll(() => stack.fake.elements("h-ratelimit").length, { timeout: 15_000 }).toBe(1);
    expect((await scene(a.page)).filter((e) => e.type === "rectangle")).toHaveLength(1);
    await expect
      .poll(() => a.page.evaluate(() => window.__cboardBoard?.sync.currentStatus().unacked))
      .toBe(0);
    expect(stack.fake.hellos()).toBe(hellosBefore);
    await a.context.close();
  });

  test("a stale rejection does not roll back a newer unflushed local edit", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-stale");
    const id = await a.page.evaluate(() => {
      const hook = window.__cboardBoard;
      if (!hook) throw new Error("no hook");
      const [el] = hook.convertToExcalidrawElements([
        { type: "rectangle", id: "stale-rect", x: 100, y: 100, width: 80, height: 60 },
      ]);
      if (!el) throw new Error("no element");
      hook.api.updateScene({
        elements: [...hook.api.getSceneElementsIncludingDeleted(), el],
        captureUpdate: hook.CaptureUpdateAction.IMMEDIATELY,
      });
      return el.id;
    });
    await expect.poll(() => stack.fake.elements("h-stale").length).toBe(1);
    await expect
      .poll(() => a.page.evaluate(() => window.__cboardBoard?.sync.currentStatus().unacked))
      .toBe(0);
    // The next batch (v_sent) is held by the server and later answered as stale. Before that
    // answer, the element is edited again; the release follows right after that edit, inside
    // the 40 ms batch window, so the newer version is still unflushed when the rejection lands.
    stack.fake.staleNext("editor-a", -1);
    const edit = (dx: number) =>
      a.page.evaluate(
        ({ target, shift }) => {
          const hook = window.__cboardBoard;
          if (!hook) throw new Error("no hook");
          const next = hook.api.getSceneElementsIncludingDeleted().map((el) =>
            el.id === target
              ? {
                  ...el,
                  x: el.x + shift,
                  version: el.version + 1,
                  versionNonce: Math.floor(Math.random() * 2 ** 31),
                }
              : el,
          );
          hook.api.updateScene({ elements: next, captureUpdate: hook.CaptureUpdateAction.NEVER });
          return next.find((el) => el.id === target)?.version ?? -1;
        },
        { target: id, shift: dx },
      );
    const sentVersion = await edit(10);
    await expect.poll(() => stack.fake.ops().filter((o) => o.boardId === "h-stale").length).toBe(2);
    const newerVersion = await edit(10);
    stack.fake.releaseStale("editor-a");
    expect(newerVersion).toBe(sentVersion + 1);
    // After the stale rejection the newer edit survives locally and is resent to the server.
    await expect
      .poll(() => stack.fake.elements("h-stale")[0]?.version, { timeout: 15_000 })
      .toBe(newerVersion);
    const local = (await scene(a.page)).find((e) => e.id === id);
    expect(local?.version).toBe(newerVersion);
    expect(stack.fake.elements("h-stale")[0]?.["x"]).toBe(120);
    await a.context.close();
  });

  test("embeddable elements from a remote peer render no iframe", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-embed");
    const [base] = shapeGrid({
      count: 1,
      columns: 1,
      width: 300,
      height: 200,
      gapX: 0,
      gapY: 0,
      prefix: "embed",
    });
    if (!base) throw new Error("grid");
    stack.fake.inject("h-embed", [
      { ...base, type: "embeddable", link: "https://example.com/embed", x: 50, y: 50 },
    ]);
    await expect.poll(async () => (await scene(a.page)).length).toBe(1);
    await a.page.waitForTimeout(500);
    expect(await a.page.locator("iframe").count()).toBe(0);
    await a.context.close();
  });

  test("agent elements are not echoed back as local edits", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "ai-summary");
    const [withIndex, withoutIndex] = shapeGrid({
      count: 2,
      columns: 2,
      width: 120,
      height: 80,
      gapX: 40,
      gapY: 40,
      prefix: "agent",
    });
    if (!withIndex || !withoutIndex) throw new Error("grid");
    stack.fake.inject("ai-summary", [withIndex, { ...withoutIndex, index: null }]);
    await expect.poll(async () => (await scene(a.page)).length).toBe(2);
    await a.page.waitForTimeout(500);
    expect(stack.fake.ops().filter((o) => o.boardId === "ai-summary")).toHaveLength(0);
    // Selecting one shows who made it, from the server's author metadata.
    await a.page.evaluate((id) => {
      window.__cboardBoard?.api.updateScene({ appState: { selectedElementIds: { [id]: true } } });
    }, withIndex.id);
    await expect(a.page.getByTestId("made-by")).toContainText("made by an agent");
    await a.context.close();
  });

  test("images upload by content hash and load in another context", async ({ browser }) => {
    const a = await openAs(browser, "editor-a", "h-images");
    // A 1x1 PNG.
    const png =
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const box = await a.page.locator("canvas.interactive").boundingBox();
    if (!box) throw new Error("no canvas");
    await a.page.evaluate(
      async ({ data, x, y }) => {
        const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
        const transfer = new DataTransfer();
        transfer.items.add(new File([bytes], "dot.png", { type: "image/png" }));
        const target = document.querySelector("canvas.interactive");
        target?.dispatchEvent(
          new DragEvent("drop", { dataTransfer: transfer, clientX: x, clientY: y, bubbles: true }),
        );
        await Promise.resolve();
      },
      { data: png, x: box.x + 300, y: box.y + 300 },
    );
    await expect.poll(() => stack.fake.uploads().length, { timeout: 15_000 }).toBe(1);
    // The fake server checked sha256(bytes) == path hash; Excalidraw re-encodes on insert, so
    // the client re-keys the file to the hash of the bytes it actually stores.
    const upload = stack.fake.uploads()[0];
    expect(upload?.mime).toBe("image/png");
    await expect
      .poll(() => stack.fake.elements("h-images").find((e) => e.type === "image")?.["fileId"])
      .toBe(upload?.sha256);
    const b = await openAs(browser, "editor-b", "h-images");
    await expect
      .poll(() =>
        b.page.evaluate(
          (sha) => Boolean(sha && window.__cboardBoard?.api.getFiles()[sha]),
          upload?.sha256,
        ),
      )
      .toBe(true);
    await a.context.close();
    await b.context.close();
  });

  test(`boards above ${String(LIMITS.elementWarningCount)} elements show a warning`, async ({
    browser,
  }) => {
    stack.fake.seed(
      "h-big",
      shapeGrid({
        count: LIMITS.elementWarningCount + 1,
        columns: 60,
        width: 20,
        height: 20,
        gapX: 10,
        gapY: 10,
        prefix: "big",
      }),
    );
    const a = await openAs(browser, "editor-a", "h-big");
    await expect(a.page.getByTestId("size-warning")).toContainText("2,001 elements");
    await a.context.close();
  });

  test("audit overrides keep Excalidraw's Mermaid conversion working", async ({ browser }) => {
    // package.json overrides lodash-es (4.18.1) and Excalidraw's nanoid (3.3.20); both are used
    // by @excalidraw/mermaid-to-excalidraw (Excalidraw's "Text to diagram"). Run it for real.
    const { context, page } = await openAs(browser, "editor-a", "h-sketch");
    const result = await page.evaluate(async () => {
      const url = "/@id/@excalidraw/mermaid-to-excalidraw";
      const mod = (await import(/* @vite-ignore */ url)) as {
        parseMermaidToExcalidraw: (
          text: string,
        ) => Promise<{ elements: { id: string; type: string }[] }>;
      };
      const { elements } = await mod.parseMermaidToExcalidraw(
        "flowchart TD\n  A[Start] --> B{Choice}\n  B --> C[One]\n  B --> D[Two]",
      );
      return {
        count: elements.length,
        ids: new Set(elements.map((e) => e.id)).size,
        types: [...new Set(elements.map((e) => e.type))].sort(),
      };
    });
    expect(result.count).toBeGreaterThanOrEqual(7);
    expect(result.ids).toBe(result.count);
    expect(result.types).toEqual(expect.arrayContaining(["arrow", "diamond", "rectangle"]));
    await context.close();
  });
});

test.describe("boards: layout, keyboard and accessibility", () => {
  for (const viewport of [
    { width: 390, height: 844, name: "phone" },
    { width: 820, height: 1180, name: "tablet" },
    { width: 1440, height: 900, name: "desktop" },
  ]) {
    test(`${viewport.name} ${String(viewport.width)}x${String(viewport.height)}: no horizontal scroll, usable toolbar`, async ({
      browser,
    }) => {
      const context = await browser.newContext({
        baseURL: stack.webOrigin,
        viewport: { width: viewport.width, height: viewport.height },
        ...(viewport.name === "phone" ? { hasTouch: true, isMobile: true } : {}),
      });
      await stack.as(context, "editor-a");
      const page = await context.newPage();
      await page.goto(boardUrl("h-sketch"));
      await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
      const overflow = () =>
        page.evaluate(() => ({
          doc: document.documentElement.scrollWidth - document.documentElement.clientWidth,
          body: document.body.scrollWidth - document.body.clientWidth,
        }));
      expect(await overflow()).toEqual({ doc: 0, body: 0 });
      await page.screenshot({ path: `test-results/boards-${viewport.name}.png` });
      const tool = page.locator('label:has([data-testid="toolbar-rectangle"])').first();
      await expect(tool).toBeVisible();
      const box = await tool.boundingBox();
      expect(box).not.toBeNull();
      if (box) {
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual(viewport.width);
        expect(box.y + box.height).toBeLessThanOrEqual(viewport.height);
        expect(Math.min(box.width, box.height)).toBeGreaterThanOrEqual(24);
      }
      await tool.click();
      await expect
        .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().activeTool.type))
        .toBe("rectangle");
      // The shared canvas control replaces Excalidraw's own zoom buttons.
      const zoomGroup = page.getByRole("group", { name: "Zoom" });
      await expect(zoomGroup.getByRole("button", { name: "Fit", exact: true })).toBeVisible();
      expect(await page.locator(".excalidraw .zoom-actions").isVisible()).toBe(false);
      await expect(zoomGroup).toContainText("100%");
      await zoomGroup.getByRole("button", { name: "Zoom in" }).click();
      await expect
        .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().zoom.value))
        .toBeCloseTo(1.25, 2);
      await expect(zoomGroup).toContainText("125%");
      await zoomGroup.getByRole("button", { name: /reset to 100%/ }).click();
      await expect
        .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().zoom.value))
        .toBeCloseTo(1, 2);
      if (viewport.name !== "phone") {
        // The wheel zooms at the pointer instead of scrolling the board.
        const area = await page.locator("canvas.interactive").boundingBox();
        if (!area) throw new Error("no canvas");
        await page.mouse.move(area.x + area.width / 2, area.y + area.height / 2);
        const scrollY = await page.evaluate(
          () => window.__cboardBoard?.api.getAppState().scrollY ?? 0,
        );
        await page.mouse.wheel(0, -120);
        await expect
          .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().zoom.value))
          .toBeGreaterThan(1.2);
        // While zooming the cached element bitmaps are reused (smooth on big boards); once the
        // zoom settles they are redrawn at full sharpness.
        const cacheIgnore = () =>
          page.evaluate(() => window.__cboardBoard?.api.getAppState().shouldCacheIgnoreZoom);
        expect(await cacheIgnore()).toBe(true);
        await expect.poll(cacheIgnore).toBe(false);
        await page.mouse.wheel(0, 120);
        await expect
          .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().zoom.value))
          .toBeCloseTo(1, 2);
        // Zooming in and back out at the same point leaves the view where it was.
        expect(
          await page.evaluate(() => window.__cboardBoard?.api.getAppState().scrollY ?? 0),
        ).toBeCloseTo(scrollY, 0);
        // A trackpad two-finger swipe pans instead of zooming.
        await page.waitForTimeout(200);
        const scrollX = await page.evaluate(
          () => window.__cboardBoard?.api.getAppState().scrollX ?? 0,
        );
        await page.mouse.wheel(60, 0);
        await expect
          .poll(() => page.evaluate(() => window.__cboardBoard?.api.getAppState().scrollX ?? 0))
          .toBeCloseTo(scrollX - 60, 0);
        expect(
          await page.evaluate(() => window.__cboardBoard?.api.getAppState().zoom.value),
        ).toBeCloseTo(1, 2);
      }
      if (viewport.name === "phone") {
        // Touch devices get a pen-mode switch driving Excalidraw's own pen mode.
        const pen = page.getByRole("button", { name: "Pen mode" });
        await expect(pen).toHaveAttribute("aria-pressed", "false");
        await pen.click();
        await expect(pen).toHaveAttribute("aria-pressed", "true");
        expect(await page.evaluate(() => window.__cboardBoard?.api.getAppState().penMode)).toBe(
          true,
        );
        await pen.click();
        await expect(pen).toHaveAttribute("aria-pressed", "false");
        // Tabs: the board list and the board are each full screen.
        await expect(page.getByRole("navigation", { name: "Boards" })).toBeHidden();
        await page.getByRole("button", { name: "Boards", exact: true }).click();
        await expect(page.getByRole("navigation", { name: "Boards" })).toBeVisible();
        await expect(page.locator(".board-canvas")).toBeHidden();
        expect(await overflow()).toEqual({ doc: 0, body: 0 });
        await page.getByRole("link", { name: /Planning/ }).click();
        await expect(page).toHaveURL(/\/boards\/h-plan$/);
        await expect(page.locator(".board-canvas")).toBeVisible();
      } else {
        await expect(page.getByRole("navigation", { name: "Boards" })).toBeVisible();
        await expect(page.getByText("Sources: Sketches, Planning")).toBeVisible();
      }
      await context.close();
    });
  }

  test("board switcher and toolbar are keyboard-reachable", async ({ browser }) => {
    const { context, page } = await openAs(browser, "editor-a", "h-sketch");
    const seen: string[] = [];
    let reachedSwitcher = false;
    let reachedToolbar = false;
    for (let i = 0; i < 80 && !(reachedSwitcher && reachedToolbar); i++) {
      await page.keyboard.press("Tab");
      const where = await page.evaluate(() => {
        const el = document.activeElement;
        if (!el)
          return { label: "none", switcher: false, tool: null as string | null, radio: false };
        return {
          label: `${el.tagName.toLowerCase()} ${el.getAttribute("data-testid") ?? el.textContent.trim().slice(0, 30)}`,
          switcher: Boolean(el.closest('nav[aria-label="Boards"]')),
          tool: el.getAttribute("data-testid"),
          radio: el instanceof HTMLInputElement && el.type === "radio",
        };
      });
      seen.push(where.label);
      if (where.switcher) reachedSwitcher = true;
      if (where.tool?.startsWith("toolbar-") && where.radio && !reachedToolbar) {
        reachedToolbar = true;
        // The tools are one radio group: Tab lands on the checked tool, arrows choose another.
        await page.keyboard.press("ArrowRight");
        await page.keyboard.press("ArrowRight");
      }
    }
    test.info().annotations.push({ type: "tab order", description: seen.join(" | ") });
    expect(reachedSwitcher, seen.join(" | ")).toBe(true);
    expect(reachedToolbar, seen.join(" | ")).toBe(true);
    expect(
      await page.evaluate(() => window.__cboardBoard?.api.getAppState().activeTool.type),
      seen.join(" | "),
    ).not.toBe("selection");
    // Enter on a switcher link opens that board.
    await page.getByRole("link", { name: /Planning/ }).focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/\/boards\/h-plan$/);
    await expect(page.getByRole("link", { name: /Planning/ })).toHaveAttribute(
      "aria-current",
      "page",
    );
    await context.close();
  });

  for (const view of [
    { name: "editor desktop", user: "editor-a", width: 1440, height: 900 },
    { name: "viewer tablet", user: "viewer", width: 820, height: 1180 },
    { name: "editor phone", user: "editor-a", width: 390, height: 844 },
  ]) {
    test(`axe: no serious or critical violations (${view.name})`, async ({ browser }) => {
      const context = await browser.newContext({
        baseURL: stack.webOrigin,
        viewport: { width: view.width, height: view.height },
      });
      await stack.as(context, view.user);
      const page = await context.newPage();
      await page.goto(boardUrl("h-sketch"));
      await expect(page.getByTestId("connection")).toHaveText("Live", { timeout: 60_000 });
      const scans = [await new AxeBuilder({ page }).exclude("canvas").analyze()];
      if (view.width < 700) {
        await page.getByRole("button", { name: "Boards", exact: true }).click();
        scans.push(await new AxeBuilder({ page }).exclude("canvas").analyze());
      }
      const bad = scans
        .flatMap((s) => s.violations)
        .filter((v) => v.impact === "serious" || v.impact === "critical")
        .map((v) => ({
          id: v.id,
          impact: v.impact,
          targets: v.nodes.map((n) => n.target.join(" ")).slice(0, 5),
        }));
      test.info().annotations.push({
        type: "axe",
        description: JSON.stringify({
          view: view.name,
          violations: scans.flatMap((s) => s.violations).map((v) => `${v.id}:${String(v.impact)}`),
        }),
      });
      expect(bad).toEqual([]);
      await context.close();
    });
  }
});
