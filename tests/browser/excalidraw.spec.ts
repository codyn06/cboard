import { FIXTURES } from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";
import { inkContract } from "./ink-contract.js";

inkContract("excalidraw");

async function ready(page: Page): Promise<void> {
  await page.goto("/");
  await page.waitForFunction(() => window.__ink !== undefined);
}

async function draw(page: Page, name: string): Promise<void> {
  await page.evaluate(async (n) => {
    const ink = window.__ink;
    if (!ink) throw new Error("hook missing");
    await ink.replay(n);
    await ink.idle();
  }, name);
}

const fixturePositions = (name: string) =>
  (FIXTURES.find((f) => f.name === name)?.events ?? []).flatMap((e) =>
    e.type === "pointerdown" ? [e.sample] : e.coalesced,
  );

test.describe("excalidraw: adapter specifics", () => {
  test("reload rebuilds the Excalidraw scene from ink-core IndexedDB alone", async ({ page }) => {
    await ready(page);
    await draw(page, "rectangle-pen");
    const before = await page.evaluate(() => window.__ink?.strokes() ?? []);
    const id = before[0]?.head.stroke_id ?? "";

    // Excalidraw keeps nothing of its own: no localStorage keys, only ink-core's database.
    const storage = await page.evaluate(async () => ({
      local: Object.keys(localStorage),
      dbs: (await indexedDB.databases()).map((d) => d.name),
    }));
    expect(storage).toEqual({ local: [], dbs: ["cboard-ink-prototype"] });

    await page.reload();
    await page.waitForFunction(() => window.__ink !== undefined);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
    const rendered = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, id);
    const stored = before[0]?.points ?? [];
    expect(rendered).toHaveLength(stored.length);
    rendered?.forEach((p, i) => {
      expect(p.x).toBeCloseTo(stored[i]?.x ?? NaN, 6);
      expect(p.y).toBeCloseTo(stored[i]?.y ?? NaN, 6);
      expect(p.pressure).toBe(stored[i]?.pressure);
    });
  });

  test("panning Excalidraw changes the capture transform, not stored ink", async ({ page }) => {
    await ready(page);
    await draw(page, "rectangle-pen");
    const [first] = await page.evaluate(() => window.__ink?.strokes() ?? []);

    // Hand input to Excalidraw, pan with the wheel, then return to ink capture.
    await page.getByLabel(/Excalidraw tools/).check();
    await page.mouse.move(640, 400);
    await page.mouse.wheel(120, 80);
    await page.getByLabel(/Excalidraw tools/).uncheck();

    await draw(page, "letter-O-pen");
    const all = await page.evaluate(() => window.__ink?.strokes() ?? []);
    const firstAgain = all.find((s) => s.head.stroke_id === first?.head.stroke_id);
    expect(firstAgain?.points).toEqual(first?.points);

    const second = all.find((s) => s.head.stroke_id !== first?.head.stroke_id);
    const raw = fixturePositions("letter-O-pen");
    const dx = (second?.points[0]?.x ?? NaN) - (raw[0]?.x ?? NaN);
    const dy = (second?.points[0]?.y ?? NaN) - (raw[0]?.y ?? NaN);
    // Scene coordinates moved with the pan, by one constant translation for every point.
    expect(Math.hypot(dx, dy)).toBeGreaterThan(10);
    second?.points.forEach((p, i) => {
      expect(p.x - (raw[i]?.x ?? NaN)).toBeCloseTo(dx, 6);
      expect(p.y - (raw[i]?.y ?? NaN)).toBeCloseTo(dy, 6);
    });
  });
});
