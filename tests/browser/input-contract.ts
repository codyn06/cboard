import { FINAL_UP_FIXTURE, confirmedSamples, fixture } from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";
import { ready, replay, strokes } from "./ink-contract.js";
import { pointer, wheel } from "./pointer.js";

/**
 * Shared input-ownership contract (correction 3/4), run identically against every prototype.
 * Synthetic PointerEvents prove routing and state transitions; they do not prove hardware
 * palm rejection or real pen behaviour.
 */

const idle = (page: Page) => page.evaluate(() => window.__ink?.idle());
const camera = (page: Page) => page.evaluate(() => window.__inkTest?.camera());

function expectPoints(
  actual: readonly { x: number; y: number }[] | undefined,
  expected: { x: number; y: number }[],
) {
  expect(actual).toHaveLength(expected.length);
  actual?.forEach((p, i) => {
    expect(p.x).toBeCloseTo(expected[i]?.x ?? NaN, 6);
    expect(p.y).toBeCloseTo(expected[i]?.y ?? NaN, 6);
  });
}

export function inputContract(framework: string): void {
  test.describe(`${framework}: input ownership contract`, () => {
    test.beforeEach(async ({ page }) => {
      await ready(page, "/?test=1");
    });

    test.afterEach(async ({ page }) => {
      expect(await page.evaluate(() => window.__ink?.errors() ?? [])).toEqual([]);
    });

    test("INV2_pen_inks_from_first_pointerdown_in_navigate_mode", async ({ page }) => {
      await page.evaluate(() => window.__ink?.setMode("navigate"));
      await replay(page, "rectangle-pen");
      const [stroke] = await strokes(page);
      expect(stroke?.head.end_state).toBe("completed");
      expect(stroke?.points).toHaveLength(fixture("rectangle-pen").expected.confirmedPoints);
    });

    test("navigate mode leaves mouse input to the board, never to ink", async ({ page }) => {
      await page.evaluate(() => window.__ink?.setMode("navigate"));
      await replay(page, "mouse-line");
      expect(await strokes(page)).toEqual([]);
    });

    test("toolbar controls keep their behaviour: a pen on a button never starts ink", async ({
      page,
    }) => {
      const button = '[role="toolbar"] button';
      await pointer(page, "pointerdown", { id: 5, kind: "pen", x: 4, y: 4 }, button);
      await pointer(page, "pointerup", { id: 5, kind: "pen", x: 4, y: 4 }, button);
      await idle(page);
      expect(await strokes(page)).toEqual([]);
    });

    test("WB01_final_pointerup_position_is_stored", async ({ page }) => {
      await replay(page, FINAL_UP_FIXTURE.name);
      const [stroke] = await strokes(page);
      const expected = confirmedSamples(FINAL_UP_FIXTURE);
      expect(expected.at(-1)).not.toEqual(expected.at(-2));
      expectPoints(stroke?.points, expected);
      expect(stroke?.head.end_state).toBe("completed");
    });

    test("unexpected lostpointercapture seals the stroke interrupted with its points", async ({
      page,
    }) => {
      const f = fixture("rectangle-pen");
      await replay(page, f.name, 15);
      await pointer(page, "lostpointercapture", { id: f.pointerId, kind: "pen", x: 0, y: 0 });
      await idle(page);
      const [stroke] = await strokes(page);
      expect(stroke?.head.end_state).toBe("interrupted");
      expectPoints(stroke?.points, confirmedSamples({ events: f.events.slice(0, 15) }));
    });

    test("pointerup then lostpointercapture stays completed", async ({ page }) => {
      const f = fixture("rectangle-pen");
      await replay(page, f.name);
      await pointer(page, "lostpointercapture", { id: f.pointerId, kind: "pen", x: 0, y: 0 });
      await idle(page);
      const [stroke] = await strokes(page);
      expect(stroke?.head.end_state).toBe("completed");
      expect(stroke?.points).toHaveLength(f.expected.confirmedPoints);
    });

    test("camera is frozen during a pen stroke: touch pan, pinch and wheel are swallowed", async ({
      page,
    }) => {
      const f = fixture("rectangle-pen");
      await replay(page, f.name, 20);
      expect(await page.evaluate(() => window.__ink?.inking())).toBe(true);
      const before = await camera(page);
      await pointer(page, "pointerdown", { id: 41, kind: "touch", x: 600, y: 400 });
      await pointer(page, "pointerdown", { id: 42, kind: "touch", x: 700, y: 400 });
      await pointer(page, "pointermove", { id: 41, kind: "touch", x: 560, y: 380 });
      await pointer(page, "pointermove", { id: 42, kind: "touch", x: 760, y: 430 });
      await wheel(page, 600, 400, 240);
      await pointer(page, "pointerup", { id: 41, kind: "touch", x: 560, y: 380 });
      await pointer(page, "pointerup", { id: 42, kind: "touch", x: 760, y: 430 });
      expect(await camera(page)).toEqual(before);
      const diag = await page.evaluate(() => window.__ink?.diagnostics());
      expect(diag?.swallowedPointers).toBeGreaterThanOrEqual(2);
      expect(diag?.frozenCameraEvents).toBeGreaterThanOrEqual(1);
      const last = confirmedSamples({ events: f.events.slice(0, 20) }).at(-1) ?? { x: 0, y: 0 };
      await pointer(page, "pointerup", { id: f.pointerId, kind: "pen", ...last });
      await idle(page);
      const all = await strokes(page);
      expect(all).toHaveLength(1);
      expect(all[0]?.head.end_state).toBe("completed");
      expectPoints(all[0]?.points, confirmedSamples({ events: f.events.slice(0, 20) }));
    });

    test("touch ink then a second touch: stroke interrupted with its points, no new ink", async ({
      page,
    }) => {
      await page.evaluate(() => window.__ink?.setMode("draw"));
      const start = { x: 300, y: 300 };
      const path = [start, { x: 340, y: 320 }, { x: 380, y: 340 }];
      await pointer(page, "pointerdown", { id: 31, kind: "touch", ...start });
      for (const p of path.slice(1))
        await pointer(page, "pointermove", { id: 31, kind: "touch", ...p });
      await pointer(page, "pointerdown", { id: 32, kind: "touch", x: 520, y: 300 });
      await pointer(page, "pointermove", { id: 31, kind: "touch", x: 360, y: 360 });
      await pointer(page, "pointermove", { id: 32, kind: "touch", x: 560, y: 280 });
      // Pinch ends with one finger left: that finger pans or is ignored, never inks.
      await pointer(page, "pointerup", { id: 32, kind: "touch", x: 560, y: 280 });
      await pointer(page, "pointermove", { id: 31, kind: "touch", x: 300, y: 380 });
      await pointer(page, "pointerup", { id: 31, kind: "touch", x: 300, y: 380 });
      await idle(page);
      const all = await strokes(page);
      expect(all).toHaveLength(1);
      expect(all[0]?.head).toMatchObject({ pointer_type: "touch", end_state: "interrupted" });
      expectPoints(all[0]?.points, path);
    });

    test("pen with a resting palm: the touch never inks and the pen stroke is complete (synthetic)", async ({
      page,
    }) => {
      test.info().annotations.push({
        type: "limit",
        description: "synthetic events; not evidence of hardware palm rejection",
      });
      await pointer(page, "pointerdown", { id: 61, kind: "pen", x: 100, y: 600 });
      await pointer(page, "pointerdown", { id: 62, kind: "touch", x: 160, y: 680 });
      for (let i = 1; i <= 5; i++) {
        await pointer(page, "pointermove", { id: 61, kind: "pen", x: 100 + 20 * i, y: 600 });
        await pointer(page, "pointermove", { id: 62, kind: "touch", x: 160 + 3 * i, y: 680 });
      }
      await pointer(page, "pointerup", { id: 62, kind: "touch", x: 175, y: 680 });
      await pointer(page, "pointerup", { id: 61, kind: "pen", x: 200, y: 600 });
      await idle(page);
      const all = await strokes(page);
      expect(all).toHaveLength(1);
      expect(all[0]?.head).toMatchObject({ pointer_type: "pen", end_state: "completed" });
      expect(all[0]?.points).toHaveLength(6);
    });
  });
}
