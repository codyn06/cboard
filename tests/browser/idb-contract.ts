import { INK_DB_NAME, INK_DB_VERSION, confirmedSamples, fixture } from "@cboard/ink-core";
import { expect, test, type BrowserContext, type Page } from "@playwright/test";
import { ready, replay, strokes } from "./ink-contract.js";
import { pointer } from "./pointer.js";

/**
 * Shared IndexedDB rejection and lifecycle contract (correction 2/6). Quota exhaustion and the
 * blocked upgrade are real browser behaviour; write, seal and ambiguous failures are injected
 * through the dev-only FaultyChunkStore (`?test=1`). `fast=1` shrinks the retry budget.
 */

const FAST = "/?test=1&fast=1";
const warning = (page: Page) => page.locator(".ink-save-status");
/**
 * A minimal same-origin document for a second tab. The Vite client script URL is not a usable
 * holder: as a page it crashes or never delivers `blocked` for this database name, so the
 * second connection is held from a plain HTML page served by a route.
 */
const SECOND_TAB = "/__second-tab.html";
async function secondTab(context: BrowserContext): Promise<Page> {
  await context.route(`**${SECOND_TAB}`, (route) =>
    route.fulfill({ contentType: "text/html", body: "<!doctype html><title>second tab</title>" }),
  );
  const tab = await context.newPage();
  await tab.goto(SECOND_TAB);
  return tab;
}
const status = (page: Page) => page.evaluate(() => window.__ink?.status());

async function draw(page: Page, name: string): Promise<void> {
  await page.evaluate(async (n) => {
    await window.__ink?.replay(n);
  }, name);
}

/** Unsaved strokes are still drawn by the framework, with every confirmed point. */
async function expectVisible(page: Page, names: string[]): Promise<void> {
  const ids = await page.evaluate(() => window.__ink?.unsavedIds() ?? []);
  expect(ids).toHaveLength(names.length);
  for (const [i, id] of ids.entries()) {
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
    const rendered = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? [], id);
    expect(rendered).toHaveLength(fixture(names[i] ?? "").expected.confirmedPoints);
  }
}

/** After recovery the store holds exactly each fixture's confirmed points, no duplicates. */
async function expectStored(page: Page, names: string[]): Promise<void> {
  const all = await strokes(page);
  expect(all).toHaveLength(names.length);
  for (const name of names) {
    const f = fixture(name);
    const s = all.find(
      (x) =>
        x.head.pointer_type === f.pointerType && x.points.length === f.expected.confirmedPoints,
    );
    expect(s, name).toBeDefined();
    const want = confirmedSamples(f);
    s?.points.forEach((p, i) => {
      expect(p.x).toBeCloseTo(want[i]?.x ?? NaN, 6);
    });
    const chunks = await page.evaluate(
      (id) => window.__ink?.chunks(id) ?? [],
      s?.head.stroke_id ?? "",
    );
    expect(chunks.map((c) => c.index)).toEqual(chunks.map((_, i) => i));
    expect(s?.head.end_state).toBe(f.expected.endState);
  }
}

export function idbContract(framework: string): void {
  test.describe(`${framework}: IndexedDB rejection contract`, () => {
    test("IDB_write_failure: ink stays visible, warning shown, Retry saves every point", async ({
      page,
    }) => {
      await ready(page, FAST);
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.failAppends = 10_000;
      });
      await draw(page, "rectangle-pen");
      await expect(warning(page)).toHaveAttribute("data-warning", "true");
      // A later stroke while the first is unsaved: both stay drawn.
      await draw(page, "letter-O-pen");
      await expect.poll(async () => (await status(page))?.state).toBe("failed");
      await expectVisible(page, ["rectangle-pen", "letter-O-pen"]);
      await expect(page.getByRole("button", { name: "Export unsaved ink" })).toBeVisible();
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.failAppends = 0;
      });
      await page.getByRole("button", { name: "Retry saving" }).click();
      await page.evaluate(() => window.__ink?.idle());
      await expectStored(page, ["rectangle-pen", "letter-O-pen"]);
      await expect(warning(page)).toHaveAttribute("data-warning", "false");
      expect((await status(page))?.unsavedPoints).toBe(0);
    });

    test("IDB_seal_failure: the intended seal is retried, never skipped", async ({ page }) => {
      await ready(page, FAST);
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.failSeals = 10_000;
      });
      // Every point is durable before the cancel arrives, so the seal is its own write
      // (a seal riding on the last chunk would never reach the injected fault).
      const f = fixture("touch-cancelled");
      await page.evaluate(([n, k]) => window.__ink?.replay(n, { stopAfter: k }), [
        f.name,
        f.events.length - 1,
      ] as const);
      await expect.poll(async () => (await status(page))?.unsavedPoints).toBe(0);
      const last = f.events.at(-1)?.sample ?? { x: 0, y: 0 };
      await pointer(page, "pointercancel", {
        id: f.pointerId,
        kind: "touch",
        x: last.x,
        y: last.y,
      });
      await expect.poll(async () => (await status(page))?.state).toBe("failed");
      expect(await page.evaluate(() => window.__inkTest?.injected().length)).toBeGreaterThan(0);
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.failSeals = 0;
        window.__ink?.retrySave();
      });
      await page.evaluate(() => window.__ink?.idle());
      // touch-cancelled ends on pointercancel; its last chunk carries the seal.
      await expectStored(page, ["touch-cancelled"]);
    });

    test("IDB_transient_failure: two failed writes recover automatically within the retry budget", async ({
      page,
    }) => {
      await ready(page, FAST);
      // FAST allows 3 attempts per write: failing twice then succeeding needs no Retry click.
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.failAppends = 2;
      });
      await replay(page, "rectangle-pen");
      await expect.poll(async () => (await status(page))?.state).toBe("saved");
      expect(await page.evaluate(() => window.__inkTest?.injected().length)).toBe(2);
      await expectStored(page, ["rectangle-pen"]);
      await expect(warning(page)).toHaveAttribute("data-warning", "false");
    });

    test("IDB_ambiguous_completion: retried chunks are not duplicated", async ({ page }) => {
      await ready(page, FAST);
      await page.evaluate(() => {
        if (window.__inkTest) window.__inkTest.faults.ambiguousAppends = 2;
      });
      await replay(page, "rectangle-pen");
      await expectStored(page, ["rectangle-pen"]);
      expect(await page.evaluate(() => window.__inkTest?.injected().length)).toBe(2);
      expect(await page.evaluate(() => window.__ink?.errors() ?? [])).toEqual([]);
    });

    test("IDB_quota_exceeded (real): warning, ink kept, saved once quota returns", async ({
      page,
    }) => {
      await ready(page, FAST);
      const origin = new URL(page.url()).origin;
      const cdp = await page.context().newCDPSession(page);
      await cdp.send("Storage.overrideQuotaForOrigin", { origin, quotaSize: 1 });
      await draw(page, "rectangle-pen");
      await expect(warning(page)).toHaveAttribute("data-warning", "true");
      await expect.poll(async () => (await status(page))?.state).toBe("failed");
      test.info().annotations.push({
        type: "quota error",
        description: String((await status(page))?.lastError),
      });
      expect((await status(page))?.lastError).toMatch(/Quota/);
      await expectVisible(page, ["rectangle-pen"]);
      await cdp.send("Storage.overrideQuotaForOrigin", { origin });
      await page.getByRole("button", { name: "Retry saving" }).click();
      await page.evaluate(() => window.__ink?.idle());
      await expectStored(page, ["rectangle-pen"]);
    });

    test("IDB_blocked_upgrade (real two-connection): capture continues, late success drains", async ({
      page,
      context,
    }) => {
      // A second tab holds an older database version open and ignores versionchange. It starts
      // from a clean database, so a v2 left behind by an earlier page cannot make v1 invalid
      // (VersionError); the app then asks for the newer INK_DB_VERSION and is really blocked.
      const blocker = await secondTab(context);
      const heldVersion = await blocker.evaluate(
        (name) =>
          new Promise<number>((resolve, reject) => {
            const del = indexedDB.deleteDatabase(name);
            del.onerror = () => {
              reject(del.error ?? new Error("delete failed"));
            };
            del.onsuccess = () => {
              const r = indexedDB.open(name, 1);
              r.onsuccess = () => {
                (window as unknown as { held: IDBDatabase }).held = r.result;
                resolve(r.result.version);
              };
              r.onerror = () => {
                reject(r.error ?? new Error("open failed"));
              };
            };
          }),
        INK_DB_NAME,
      );
      expect(heldVersion).toBeLessThan(INK_DB_VERSION);
      await page.goto(FAST);
      await page.waitForFunction(() => window.__ink !== undefined);
      await expect.poll(async () => (await status(page))?.store).toBe("blocked");
      await expect(warning(page)).toHaveAttribute("data-warning", "true");
      await draw(page, "rectangle-pen");
      await draw(page, "letter-O-pen");
      // The fast budget runs out while blocked; the late open must still drain everything.
      await expect.poll(async () => (await status(page))?.state).toBe("failed");
      await expectVisible(page, ["rectangle-pen", "letter-O-pen"]);
      await blocker.evaluate(() => {
        (window as unknown as { held: IDBDatabase }).held.close();
      });
      await page.evaluate(() => window.__ink?.ready());
      await page.evaluate(() => window.__ink?.idle());
      await expectStored(page, ["rectangle-pen", "letter-O-pen"]);
      expect(await page.evaluate(() => window.__ink?.recovered)).toEqual([]);
      expect((await status(page))?.store).toBe("open");
      await blocker.close();
    });

    test("IDB_versionchange: the connection closes for another tab, reopens, and saves", async ({
      page,
      context,
    }) => {
      await ready(page, FAST);
      await replay(page, "rectangle-pen");
      const other = await secondTab(context);
      await other.evaluate(
        (name) =>
          new Promise<void>((resolve, reject) => {
            const r = indexedDB.open(name, 3);
            r.onsuccess = () => {
              r.result.close();
              resolve();
            };
            r.onerror = () => {
              reject(r.error ?? new Error("open failed"));
            };
          }),
        INK_DB_NAME,
      );
      await expect.poll(async () => (await status(page))?.store).toBe("open");
      await replay(page, "letter-O-pen");
      await expectStored(page, ["rectangle-pen", "letter-O-pen"]);
      expect(await page.evaluate(() => window.__ink?.errors() ?? [])).toEqual([]);
      await other.close();
    });
  });
}
