import {
  FIXTURES,
  chunkDigest,
  confirmedSamples,
  type InkFixture,
  type StoredStroke,
} from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";

/**
 * The shared ink prototype contract (docs/phase0-contracts.md "Ink prototype contract"),
 * run identically against every framework adapter through `window.__ink`. Synthetic
 * PointerEvents prove the code path, not hardware pen fidelity.
 */

export async function ready(page: Page, path = "/"): Promise<void> {
  await page.goto(path);
  await page.waitForFunction(() => window.__ink !== undefined);
  await page.evaluate(() => window.__ink?.ready());
}

export async function replay(page: Page, name: string, stopAfter?: number): Promise<void> {
  await page.evaluate(
    async ([n, s]) => {
      const ink = window.__ink;
      if (!ink) throw new Error("hook missing");
      await ink.replay(n, s === null ? {} : { stopAfter: s });
      await ink.idle();
    },
    [name, stopAfter ?? null] as const,
  );
}

export const strokes = (page: Page): Promise<StoredStroke[]> =>
  page.evaluate(() => window.__ink?.strokes() ?? Promise.resolve([]));

function rawPressures(f: InkFixture): number[] {
  return confirmedSamples(f).map((c) => c.pressure);
}

function rawPositions(f: InkFixture): { x: number; y: number }[] {
  return confirmedSamples(f).map((c) => ({ x: c.x, y: c.y }));
}

export function inkContract(framework: string): void {
  test.describe(`${framework}: ink prototype contract`, () => {
    test.beforeEach(async ({ page }) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(e.message));
      await ready(page);
      const caps = await page.evaluate(() => window.__ink?.capabilities);
      test.info().annotations.push({
        type: "capabilities",
        description: `${framework} ${JSON.stringify(caps)} ${page.context().browser()?.version() ?? ""}`,
      });
    });

    test.afterEach(async ({ page }) => {
      expect(await page.evaluate(() => window.__ink?.errors() ?? [])).toEqual([]);
    });

    for (const f of FIXTURES) {
      test(`WB01_WB03 ${f.name}: confirmed points stored raw; predictions drawn, never stored`, async ({
        page,
      }) => {
        await replay(page, f.name);
        const [stroke] = await strokes(page);
        expect(stroke?.head.pointer_type).toBe(f.pointerType);
        expect(stroke?.head.end_state).toBe(f.expected.endState);
        expect(stroke?.head.pressure_reported).toBe(f.expected.pressureReported);
        // Exactly the confirmed (coalesced) samples: a leaked prediction would add points.
        expect(stroke?.points).toHaveLength(f.expected.confirmedPoints);
        // PointerEvent.pressure is an IDL float: the browser reports float32-rounded values,
        // and those reported values are what is stored.
        expect(stroke?.points.map((p) => p.pressure)).toEqual(rawPressures(f).map(Math.fround));
        const positions = rawPositions(f);
        stroke?.points.forEach((p, i) => {
          expect(p.x).toBeCloseTo(positions[i]?.x ?? NaN, 6);
          expect(p.y).toBeCloseTo(positions[i]?.y ?? NaN, 6);
        });
        const ts = stroke?.points.map((p) => p.t) ?? [];
        expect(ts).toEqual([...ts].sort((a, b) => a - b));
        if (f.pointerType === "pen") expect(stroke?.points[0]?.tilt_x).toBeDefined();
        else expect(stroke?.points[0]?.tilt_x).toBeUndefined();
        if (f.events.some((e) => e.predicted.length > 0)) {
          expect(await page.evaluate(() => window.__ink?.predictedDrawn() ?? 0)).toBeGreaterThan(0);
        }
      });
    }

    test("WB02 chunks persist at most 100 ms after capture", async ({ page }) => {
      await replay(page, "rectangle-pen");
      const flushes = await page.evaluate(() => window.__ink?.flushes() ?? []);
      expect(flushes.length).toBeGreaterThan(5);
      const worst = Math.max(...flushes.map((f) => f.committed_at - f.captured_at));
      test
        .info()
        .annotations.push({ type: "worst capture-to-commit ms", description: worst.toFixed(1) });
      expect(worst).toBeLessThanOrEqual(100);
    });

    test("T1 crash mid-stroke: reload seals the stroke interrupted with identical points", async ({
      page,
    }) => {
      await replay(page, "rectangle-pen", 25);
      // Let the last scheduled flush land so "before" is everything that will ever persist.
      await expect
        .poll(async () => page.evaluate(() => window.__ink?.status().unsavedPoints))
        .toBe(0);
      const [open] = await strokes(page);
      expect(open?.head.end_state).toBe("open");
      await page.reload();
      await page.waitForFunction(() => window.__ink !== undefined);
      await page.evaluate(() => window.__ink?.ready());
      expect(await page.evaluate(() => window.__ink?.recovered)).toEqual([open?.head.stroke_id]);
      const [after] = await strokes(page);
      expect(after?.head.end_state).toBe("interrupted");
      expect(after?.points).toEqual(open?.points);
      expect(
        await page.evaluate((id) => window.__ink?.renderedLayer(id), open?.head.stroke_id ?? ""),
      ).toBe("original");
    });

    test("pointercancel seals the stroke interrupted and keeps it drawn", async ({ page }) => {
      await replay(page, "touch-cancelled");
      const [stroke] = await strokes(page);
      expect(stroke?.head.end_state).toBe("interrupted");
      expect(
        await page.evaluate((id) => window.__ink?.renderedLayer(id), stroke?.head.stroke_id ?? ""),
      ).toBe("original");
    });

    test("T2 rectangle cleanup is a separate undoable layer; Show original restores identical points", async ({
      page,
    }) => {
      await replay(page, "rectangle-pen");
      const [stroke] = await strokes(page);
      const id = stroke?.head.stroke_id ?? "";
      const digest = await chunkDigest(stroke?.points ?? []);
      const layer = () => page.evaluate((s) => window.__ink?.renderedLayer(s), id);

      expect(await page.evaluate((s) => window.__ink?.recognize(s), id)).toBeGreaterThan(0.5);
      expect(await layer()).toBe("original");
      await page.evaluate((s) => window.__ink?.applyCleanup(s), id);
      expect(await layer()).toBe("fitted");
      await page.evaluate((s) => window.__ink?.showOriginal(s), id);
      expect(await layer()).toBe("original");
      await page.evaluate(() => window.__ink?.undo());
      expect(await layer()).toBe("fitted");
      await page.evaluate(() => window.__ink?.undo());
      expect(await layer()).toBe("original");

      const [after] = await strokes(page);
      expect(await chunkDigest(after?.points ?? [])).toBe(digest);
      // Fidelity of the framework's rendered copy of the original layer (INV-2 finding).
      const rendered = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, id);
      expect(rendered).not.toBeNull();
      const deviation = Math.max(
        0,
        ...(after?.points ?? []).map((p, i) =>
          Math.hypot(p.x - (rendered?.[i]?.x ?? NaN), p.y - (rendered?.[i]?.y ?? NaN)),
        ),
      );
      test.info().annotations.push({
        type: "rendered original fidelity",
        description: `stored=${String(after?.points.length)} rendered=${String(rendered?.length)} max deviation=${String(deviation)}`,
      });
      expect.soft(rendered).toHaveLength(after?.points.length ?? -1);
      expect.soft(deviation).toBeLessThan(1e-6);
    });

    test("T3 a handwritten O stays as drawn", async ({ page }) => {
      await replay(page, "letter-O-pen");
      const [stroke] = await strokes(page);
      const id = stroke?.head.stroke_id ?? "";
      expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
      expect(await page.evaluate((s) => window.__ink?.layers(s), id)).toMatchObject({
        active: "original",
        fitted: null,
      });
    });
  });
}
