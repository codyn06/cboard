import { expect, test, type Page } from "@playwright/test";
import { inkContract } from "./ink-contract.js";

inkContract("tldraw");

/** Mirrors prototypes/tldraw/src/probe.ts; that module is not importable from Node. */
interface TldrawProbe {
  inkShapeIds(): string[];
  tryEditOriginal(strokeId: string): void;
  tldrawUndo(): void;
  drawShapeFidelity(strokeId: string): { stored: number; decoded: number; maxDeviation: number };
}
type ProbeWindow = Window & { __tldraw?: TldrawProbe };

async function drawRectangle(page: Page): Promise<string> {
  await page.goto("/");
  await page.waitForFunction(() => window.__ink !== undefined);
  return page.evaluate(async () => {
    const ink = window.__ink;
    if (!ink) throw new Error("hook missing");
    await ink.replay("rectangle-pen");
    await ink.idle();
    const [stroke] = await ink.strokes();
    return stroke?.head.stroke_id ?? "";
  });
}

test.describe("tldraw-specific", () => {
  test("reload re-renders strokes from ink-core IndexedDB alone (tldraw keeps no copy)", async ({
    page,
  }) => {
    const id = await drawRectangle(page);
    await page.reload();
    await page.waitForFunction(() => window.__ink !== undefined);
    const [stroke] = await page.evaluate(() => window.__ink?.strokes() ?? Promise.resolve([]));
    const rendered = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, id);
    expect(rendered?.map((p) => [p.x, p.y, p.pressure])).toEqual(
      stroke?.points.map((p) => [p.x, p.y, p.pressure]),
    );
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
  });

  test("INV-2 tldraw-side edits, deletes and undo cannot change the rendered original", async ({
    page,
  }) => {
    const id = await drawRectangle(page);
    const before = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, id);
    const rendered = () => page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, id);
    await page.evaluate((s) => {
      (window as ProbeWindow).__tldraw?.tryEditOriginal(s);
    }, id);
    expect(await rendered()).toEqual(before);
    await page.evaluate(() => {
      (window as ProbeWindow).__tldraw?.tldrawUndo();
    });
    expect(await rendered()).toEqual(before);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
  });

  test("built-in draw shape quantizes stored points (why the adapter uses a raw-point shape)", async ({
    page,
  }) => {
    const id = await drawRectangle(page);
    const result = await page.evaluate(
      (s) => (window as ProbeWindow).__tldraw?.drawShapeFidelity(s) ?? null,
      id,
    );
    test.info().annotations.push({
      type: "tldraw draw-shape fidelity",
      description: JSON.stringify(result),
    });
    expect(result?.decoded).toBe(result?.stored);
    expect(result?.maxDeviation).toBeGreaterThan(0);
  });
});
