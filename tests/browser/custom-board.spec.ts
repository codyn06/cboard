import { chunkDigest } from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";
import { idbContract } from "./idb-contract.js";
import { inkContract, ready, replay, strokes } from "./ink-contract.js";
import { inkJournalContract } from "./ink-journal-contract.js";
import { inputContract } from "./input-contract.js";
import { perfCases } from "./perf-cases.js";
import { drag, pointer, wheel } from "./pointer.js";

inkContract("custom-board");
inputContract("custom-board");
idbContract("custom-board");
inkJournalContract("custom-board");
perfCases("custom-board");

/** Plain-data view of the dev-only board hook (prototypes/custom-board/src/dev-hook.ts). */
interface Box {
  x: number;
  y: number;
  w: number;
  h: number;
}
interface Rec {
  kind: "frame" | "card" | "text" | "connector";
  id: string;
  locked: boolean;
  parent: string | null;
  box?: Box;
  text?: string;
  ref?: Record<string, unknown>;
  from?: string;
  to?: string;
}
interface BoardApi {
  record(id: string): Rec | null;
  selection(): string[];
  select(ids: string[]): void;
  move(ids: string[], dx: number, dy: number): { moved: boolean; reason: string | null };
  setLocked(ids: string[], locked: boolean): number;
  addFrame(id: string, box: Box): void;
  addText(text: string, at: { x: number; y: number }): string;
  connect(from: string, to: string): string;
  undo(): string | null;
  undoLabels(): string[];
  edit(id: string): boolean;
  editor(): { open: boolean; target: string | null; value: string; composing: boolean };
  message(): string;
  focusedId(): string | null;
  renderNow(): void;
  elementBox(id: string): { x: number; y: number; width: number; height: number } | null;
  line(id: string): { ax: number; ay: number; bx: number; by: number } | null;
  toBoard(sx: number, sy: number): { x: number; y: number };
  toScreen(bx: number, by: number): { x: number; y: number };
  camera(): { x: number; y: number; zoom: number };
  inkPixel(sx: number, sy: number): number[];
  inkSurface(): { css: { w: number; h: number }; backing: { w: number; h: number }; dpr: number };
  inkCount(frameId: string): number | null;
  readingOrder(): string[];
  layerOrder(): string[];
}

const bt = <R>(page: Page, method: keyof BoardApi, ...args: unknown[]): Promise<R> =>
  page.evaluate(
    ([m, a]) => {
      const t = (window as unknown as { __board?: Record<string, unknown> }).__board;
      const fn = t?.[m as string];
      if (typeof fn !== "function") throw new Error(`__board.${m as string} missing`);
      return (fn as (...x: unknown[]) => R)(...a);
    },
    [method, args] as const,
  );

const rec = async (page: Page, id: string): Promise<Rec> => {
  const r = await bt<Rec | null>(page, "record", id);
  if (!r) throw new Error(`no node ${id}`);
  return r;
};
const boxOf = async (page: Page, id: string): Promise<Box> => {
  const r = await rec(page, id);
  if (!r.box) throw new Error(`${id} has no box`);
  return r.box;
};
const camera = (page: Page) => bt<{ x: number; y: number; zoom: number }>(page, "camera");
const navigate = (page: Page) => page.evaluate(() => window.__ink?.setMode("navigate"));
const status = (page: Page) => page.evaluate(() => window.__ink?.status());
const startTest = async (page: Page): Promise<void> => {
  await ready(page, "/?test=1");
};

const CLAIM = "11111111-1111-4111-8111-111111111111";
const SNAP = "22222222-2222-4222-8222-222222222222";

async function addCard(page: Page, ref: Record<string, unknown>, at = { x: 200, y: 200 }) {
  return page.evaluate(
    ([r, p]) =>
      window.__inkTest?.addCard(
        r as unknown as Parameters<NonNullable<Window["__inkTest"]>["addCard"]>[0],
        p,
      ) ?? "",
    [ref, at] as const,
  );
}

test.describe("custom-board: layers and coordinates", () => {
  test("layers sit in the documented fixed order", async ({ page }) => {
    await startTest(page);
    expect(await bt<string[]>(page, "layerOrder")).toEqual([
      "layer ink",
      "layer base",
      "layer dom",
      "layer selection",
      "layer overlay",
    ]);
  });

  test.describe("devicePixelRatio 2", () => {
    test.use({ deviceScaleFactor: 2 });

    test("WB01_coordinate_roundtrip_under_zoom_and_dpr2", async ({ page }) => {
      await startTest(page);
      await page.evaluate(() => {
        window.__inkTest?.setCamera({ x: 120, y: -40, zoom: 2.5 });
      });
      await bt(page, "renderNow");
      const surface = await bt<{
        css: { w: number; h: number };
        backing: { w: number; h: number };
        dpr: number;
      }>(page, "inkSurface");
      // DPR only sizes the canvas backing store.
      expect(surface.dpr).toBe(2);
      expect(surface.backing.w).toBe(surface.css.w * 2);
      expect(surface.backing.h).toBe(surface.css.h * 2);

      for (const [sx, sy] of [
        [0, 0],
        [400, 300],
        [1279, 799],
      ] as const) {
        const b = await bt<{ x: number; y: number }>(page, "toBoard", sx, sy);
        expect(b.x).toBeCloseTo(sx / 2.5 + 120, 9);
        expect(b.y).toBeCloseTo(sy / 2.5 - 40, 9);
        const s = await bt<{ x: number; y: number }>(page, "toScreen", b.x, b.y);
        expect(s.x).toBeCloseTo(sx, 9);
        expect(s.y).toBeCloseTo(sy, 9);
      }

      // A pen stroke at known screen points is stored in board coordinates ...
      const from = { x: 400, y: 300 };
      const to = { x: 440, y: 320 };
      await drag(page, "pen", 7, from, to);
      await page.evaluate(() => window.__ink?.idle());
      const [stroke] = await strokes(page);
      expect(stroke?.points[0]?.x).toBeCloseTo(400 / 2.5 + 120, 6);
      expect(stroke?.points[0]?.y).toBeCloseTo(300 / 2.5 - 40, 6);
      expect(stroke?.points.at(-1)?.x).toBeCloseTo(440 / 2.5 + 120, 6);
      expect(stroke?.points.at(-1)?.y).toBeCloseTo(320 / 2.5 - 40, 6);
      // ... and the canvas draws it at that screen position, in device pixels.
      await bt(page, "renderNow");
      const px = await bt<number[]>(page, "inkPixel", 420, 310);
      expect(px[3]).toBeGreaterThan(0);
      const empty = await bt<number[]>(page, "inkPixel", 420, 360);
      expect(empty[3]).toBe(0);

      // A DOM card placed at the same board point lands at the same screen point.
      await page.evaluate((c) => {
        window.__inkTest?.defineObject("Claim", c, "Claim A");
      }, CLAIM);
      const card = await addCard(
        page,
        { kind: "Claim", id: CLAIM, mode: "follow" },
        { x: 280, y: 80 },
      );
      await bt(page, "renderNow");
      const el = await bt<{ x: number; y: number; width: number }>(page, "elementBox", card);
      expect(el.x).toBeCloseTo(400, 1);
      expect(el.y).toBeCloseTo(300, 1);
      expect(el.width).toBeCloseTo(200 * 2.5, 1);
    });
  });

  test("wheel zoom keeps the board point under the cursor", async ({ page }) => {
    await startTest(page);
    await page.evaluate(() => window.__ink?.setMode("navigate"));
    const before = await bt<{ x: number; y: number }>(page, "toBoard", 600, 400);
    await wheel(page, 600, 400, -240);
    const cam = await camera(page);
    expect(cam.zoom).toBeGreaterThan(1.2);
    const after = await bt<{ x: number; y: number }>(page, "toBoard", 600, 400);
    expect(after.x).toBeCloseTo(before.x, 6);
    expect(after.y).toBeCloseTo(before.y, 6);
  });

  test("two-finger pinch in navigate mode zooms about the midpoint", async ({ page }) => {
    await startTest(page);
    await navigate(page);
    const mid = await bt<{ x: number; y: number }>(page, "toBoard", 600, 400);
    await pointer(page, "pointerdown", { id: 71, kind: "touch", x: 500, y: 400 });
    await pointer(page, "pointerdown", { id: 72, kind: "touch", x: 700, y: 400 });
    await pointer(page, "pointermove", { id: 71, kind: "touch", x: 400, y: 400 });
    await pointer(page, "pointermove", { id: 72, kind: "touch", x: 800, y: 400 });
    await pointer(page, "pointerup", { id: 71, kind: "touch", x: 400, y: 400 });
    await pointer(page, "pointerup", { id: 72, kind: "touch", x: 800, y: 400 });
    expect((await camera(page)).zoom).toBeCloseTo(2, 6);
    const after = await bt<{ x: number; y: number }>(page, "toBoard", 600, 400);
    expect(after.x).toBeCloseTo(mid.x, 6);
  });

  test("touch ink turned pinch (handover) zooms the camera and leaves the stroke interrupted", async ({
    page,
  }) => {
    await startTest(page);
    await page.evaluate(() => window.__ink?.setMode("draw"));
    await pointer(page, "pointerdown", { id: 81, kind: "touch", x: 500, y: 400 });
    await pointer(page, "pointermove", { id: 81, kind: "touch", x: 510, y: 405 });
    await pointer(page, "pointerdown", { id: 82, kind: "touch", x: 700, y: 400 });
    await pointer(page, "pointermove", { id: 82, kind: "touch", x: 900, y: 400 });
    await pointer(page, "pointerup", { id: 82, kind: "touch", x: 900, y: 400 });
    await pointer(page, "pointerup", { id: 81, kind: "touch", x: 510, y: 405 });
    await page.evaluate(() => window.__ink?.idle());
    const all = await strokes(page);
    expect(all).toHaveLength(1);
    expect(all[0]?.head.end_state).toBe("interrupted");
    // Fingers went from 190 px to 390 px apart.
    expect((await camera(page)).zoom).toBeGreaterThan(1.9);
  });

  test("keyboard camera: plus and minus zoom, arrows pan when nothing is focused or selected", async ({
    page,
  }) => {
    await startTest(page);
    await page.keyboard.press("+");
    expect((await camera(page)).zoom).toBeCloseTo(1.25, 6);
    await page.keyboard.press("-");
    expect((await camera(page)).zoom).toBeCloseTo(1, 6);
    const before = await camera(page);
    await page.keyboard.press("ArrowRight");
    expect((await camera(page)).x).toBeGreaterThan(before.x);
  });
});

test.describe("custom-board: selection, move, frames, connectors, locks", () => {
  test.beforeEach(async ({ page }) => {
    await startTest(page);
    await navigate(page);
  });

  test("select and move by drag; shift toggles; arrows move; each is one undo step", async ({
    page,
  }) => {
    const a = await bt<string>(page, "addText", "Alpha", { x: 300, y: 300 });
    const b = await bt<string>(page, "addText", "Beta", { x: 500, y: 300 });
    await bt(page, "renderNow");
    await page.mouse.click(320, 312);
    expect(await bt<string[]>(page, "selection")).toEqual([a]);
    await page.keyboard.down("Shift");
    await page.mouse.click(520, 312);
    await page.keyboard.up("Shift");
    expect(await bt<string[]>(page, "selection")).toEqual([a, b]);
    await page.keyboard.down("Shift");
    await page.mouse.click(520, 312);
    await page.keyboard.up("Shift");
    expect(await bt<string[]>(page, "selection")).toEqual([a]);

    const before = await boxOf(page, a);
    await page.mouse.move(320, 312);
    await page.mouse.down();
    await page.mouse.move(350, 330, { steps: 5 });
    await page.mouse.move(370, 342, { steps: 5 });
    await page.mouse.up();
    const moved = await boxOf(page, a);
    expect(moved.x).toBeCloseTo(before.x + 50, 6);
    expect(moved.y).toBeCloseTo(before.y + 30, 6);
    expect((await boxOf(page, b)).x).toBe(500);

    await page.keyboard.press("ArrowDown");
    expect((await boxOf(page, a)).y).toBeCloseTo(before.y + 40, 6);
    await bt(page, "undo");
    await bt(page, "undo");
    expect((await boxOf(page, a)).x).toBe(before.x);
    expect((await boxOf(page, a)).y).toBe(before.y);
  });

  test("click on empty space clears the selection; shift-drag marquee selects enclosed nodes", async ({
    page,
  }) => {
    const a = await bt<string>(page, "addText", "Alpha", { x: 300, y: 300 });
    const b = await bt<string>(page, "addText", "Beta", { x: 500, y: 300 });
    await bt(page, "renderNow");
    await page.mouse.click(320, 312);
    await page.mouse.click(900, 600);
    expect(await bt<string[]>(page, "selection")).toEqual([]);
    await page.keyboard.down("Shift");
    await page.mouse.move(250, 250);
    await page.mouse.down();
    await page.mouse.move(700, 400, { steps: 6 });
    await page.mouse.up();
    await page.keyboard.up("Shift");
    expect((await bt<string[]>(page, "selection")).sort()).toEqual([a, b].sort());
  });

  test("WB10_frame_move_moves_children_exactly_once", async ({ page }) => {
    await bt(page, "addFrame", "F", { x: 100, y: 100, w: 400, h: 300 });
    const card = await bt<string>(page, "addText", "inside", { x: 200, y: 200 });
    const outside = await bt<string>(page, "addText", "outside", { x: 700, y: 200 });
    expect((await rec(page, card)).parent).toBe("F");
    expect((await rec(page, outside)).parent).toBeNull();
    await bt(page, "renderNow");
    const f0 = await boxOf(page, "F");
    const c0 = await boxOf(page, card);

    // Pointer drag on the frame title bar.
    await page.mouse.move(130, 110);
    await page.mouse.down();
    await page.mouse.move(150, 120, { steps: 4 });
    await page.mouse.move(170, 135, { steps: 4 });
    await page.mouse.up();
    const f1 = await boxOf(page, "F");
    const c1 = await boxOf(page, card);
    expect(f1.x - f0.x).toBeCloseTo(40, 6);
    expect(f1.y - f0.y).toBeCloseTo(25, 6);
    expect(c1.x - c0.x).toBeCloseTo(40, 6);
    expect(c1.y - c0.y).toBeCloseTo(25, 6);
    expect((await boxOf(page, outside)).x).toBe(700);
    expect((await rec(page, card)).parent).toBe("F");

    // Frame and child both selected: the child still moves once.
    await bt(page, "select", ["F", card]);
    const r = await bt<{ moved: boolean }>(page, "move", ["F", card], 10, 0);
    expect(r.moved).toBe(true);
    expect((await boxOf(page, card)).x - c1.x).toBeCloseTo(10, 6);
    expect((await boxOf(page, "F")).x - f1.x).toBeCloseTo(10, 6);

    // One undo step restores both.
    await bt(page, "undo");
    expect((await boxOf(page, card)).x).toBeCloseTo(c1.x, 6);
    await bt(page, "undo");
    expect((await boxOf(page, card)).x).toBeCloseTo(c0.x, 6);
    expect((await boxOf(page, "F")).x).toBeCloseTo(f0.x, 6);
  });

  test("a node dropped into a frame becomes its child", async ({ page }) => {
    await bt(page, "addFrame", "F", { x: 600, y: 100, w: 400, h: 300 });
    const t = await bt<string>(page, "addText", "drop", { x: 100, y: 200 });
    await bt(page, "renderNow");
    await drag(page, "mouse", 1, { x: 120, y: 212 }, { x: 720, y: 232 });
    expect((await rec(page, t)).parent).toBe("F");
  });

  test("WB09_connector_follows_endpoints_and_stays_visual", async ({ page }) => {
    await page.evaluate(
      ([c, s]) => {
        window.__inkTest?.defineObject("Claim", c, "Claim A");
        window.__inkTest?.defineObject("Claim", s, "Claim B");
      },
      [CLAIM, SNAP] as const,
    );
    const c1 = await addCard(
      page,
      { kind: "Claim", id: CLAIM, mode: "follow" },
      { x: 100, y: 100 },
    );
    const c2 = await addCard(page, { kind: "Claim", id: SNAP, mode: "follow" }, { x: 600, y: 300 });
    const conn = await bt<string>(page, "connect", c1, c2);
    await bt(page, "renderNow");
    const l0 = await bt<{ ax: number; ay: number; bx: number; by: number }>(page, "line", conn);
    // Endpoints are on the card borders, on the line between the centres.
    const b1 = await boxOf(page, c1);
    const b2 = await boxOf(page, c2);
    const onBorder = (v: number, edges: number[]) => edges.some((e) => Math.abs(v - e) < 1e-6);
    expect(onBorder(l0.ax, [b1.x, b1.x + b1.w]) || onBorder(l0.ay, [b1.y, b1.y + b1.h])).toBe(true);
    expect(onBorder(l0.bx, [b2.x, b2.x + b2.w]) || onBorder(l0.by, [b2.y, b2.y + b2.h])).toBe(true);
    // The endpoints lie on the line between the card centres.
    const cx1 = b1.x + b1.w / 2;
    const cy1 = b1.y + b1.h / 2;
    const cx2 = b2.x + b2.w / 2;
    const cy2 = b2.y + b2.h / 2;
    const cross = (px: number, py: number) => (px - cx1) * (cy2 - cy1) - (py - cy1) * (cx2 - cx1);
    expect(Math.abs(cross(l0.ax, l0.ay))).toBeLessThan(1e-6);
    expect(Math.abs(cross(l0.bx, l0.by))).toBeLessThan(1e-6);
    expect(await page.locator("line.connector").getAttribute("x1")).toBe(String(l0.ax));

    await bt(page, "select", [c1]);
    await bt<unknown>(page, "move", [c1], 0, 200);
    await bt(page, "renderNow");
    const l1 = await bt<{ ax: number; ay: number; bx: number; by: number }>(page, "line", conn);
    expect(l1.ay).toBeGreaterThan(l0.ay + 50);
    // The unmoved end still sits on its card's border.
    expect(onBorder(l1.bx, [b2.x, b2.x + b2.w]) || onBorder(l1.by, [b2.y, b2.y + b2.h])).toBe(true);
    const attr = Number(await page.locator("line.connector").getAttribute("y1"));
    expect(attr).toBeCloseTo(l1.ay, 6);

    // Visual only: no relationship, evidence or review fields; endpoints are card ids.
    const r = await rec(page, conn);
    expect(Object.keys(r).sort()).toEqual(["from", "id", "kind", "locked", "parent", "to"]);
    // The connector tracks its endpoint through undo too.
    await bt(page, "undo");
    await bt(page, "renderNow");
    expect((await bt<{ ay: number }>(page, "line", conn)).ay).toBeCloseTo(l0.ay, 6);
  });

  test("WB11_locked_nodes_refuse_move_and_edit", async ({ page }) => {
    const t = await bt<string>(page, "addText", "Locked text", { x: 300, y: 300 });
    await bt(page, "renderNow");
    expect(await bt<number>(page, "setLocked", [t], true)).toBe(1);
    const before = await boxOf(page, t);

    // Pointer drag refused.
    await page.mouse.move(320, 312);
    await page.mouse.down();
    await page.mouse.move(400, 360, { steps: 5 });
    await page.mouse.up();
    expect(await boxOf(page, t)).toEqual(before);
    expect(await bt<string>(page, "message")).toMatch(/locked/i);

    // Keyboard move refused.
    await bt(page, "select", [t]);
    await page.keyboard.press("ArrowRight");
    expect(await boxOf(page, t)).toEqual(before);
    expect((await bt<{ moved: boolean }>(page, "move", [t], 5, 5)).moved).toBe(false);

    // Edit refused.
    expect(await bt<boolean>(page, "edit", t)).toBe(false);
    expect((await bt<{ open: boolean }>(page, "editor")).open).toBe(false);
    expect((await rec(page, t)).text).toBe("Locked text");

    // A locked frame refuses to move, and leaves its children where they were.
    await bt(page, "addFrame", "F", { x: 600, y: 100, w: 300, h: 300 });
    const child = await bt<string>(page, "addText", "child", { x: 650, y: 200 });
    await bt(page, "setLocked", ["F"], true);
    expect((await bt<{ moved: boolean }>(page, "move", ["F"], 20, 20)).moved).toBe(false);
    expect((await boxOf(page, child)).x).toBe(650);
    // The unlocked child alone may still move, and unlocking the frame allows the frame to.
    expect((await bt<{ moved: boolean }>(page, "move", [child], 5, 0)).moved).toBe(true);
    await bt(page, "setLocked", ["F"], false);
    expect((await bt<{ moved: boolean }>(page, "move", ["F"], 20, 20)).moved).toBe(true);
    // A locked child blocks its frame as a whole.
    await bt(page, "setLocked", [child], true);
    expect((await bt<{ moved: boolean }>(page, "move", ["F"], 20, 20)).moved).toBe(false);
  });

  test("INV2_ink_is_always_locked: selecting a stroke never moves or alters it", async ({
    page,
  }) => {
    await replay(page, "rectangle-pen");
    const [stroke] = await strokes(page);
    const id = stroke?.head.stroke_id ?? "";
    const digest = await chunkDigest(stroke?.points ?? []);
    const first = stroke?.points[0] ?? { x: 0, y: 0 };
    await bt(page, "renderNow");
    const s = await bt<{ x: number; y: number }>(page, "toScreen", first.x, first.y);
    await page.mouse.click(s.x, s.y);
    expect(await bt<string[]>(page, "selection")).toEqual([id]);
    await page.mouse.move(s.x, s.y);
    await page.mouse.down();
    await page.mouse.move(s.x + 80, s.y + 40, { steps: 5 });
    await page.mouse.up();
    expect((await bt<{ moved: boolean }>(page, "move", [id], 10, 10)).moved).toBe(false);
    await bt(page, "setLocked", [id], false);
    const [after] = await strokes(page);
    expect(await chunkDigest(after?.points ?? [])).toBe(digest);
    expect(await page.evaluate((i) => window.__ink?.renderedPoints(i)?.length, id)).toBe(
      stroke?.points.length,
    );
  });

  test("undo is chronological across board commands and cleanup, and never deletes chunks", async ({
    page,
  }) => {
    await page.evaluate(() => window.__ink?.setMode("draw"));
    await replay(page, "rectangle-pen");
    const [stroke] = await strokes(page);
    const id = stroke?.head.stroke_id ?? "";
    const chunksBefore = await page.evaluate((i) => window.__ink?.chunks(i), id);
    const t = await bt<string>(page, "addText", "one", { x: 600, y: 500 });
    await bt(page, "move", [t], 30, 0);
    await page.evaluate((i) => window.__ink?.applyCleanup(i), id);
    await bt(page, "setLocked", [t], true);
    expect(await bt<string[]>(page, "undoLabels")).toEqual(["add text", "move", "cleanup", "lock"]);

    const layer = () => page.evaluate((i) => window.__ink?.renderedLayer(i), id);
    expect(await layer()).toBe("fitted");
    await page.evaluate(() => window.__ink?.undo());
    expect((await rec(page, t)).locked).toBe(false);
    expect(await layer()).toBe("fitted");
    await page.evaluate(() => window.__ink?.undo());
    expect(await layer()).toBe("original");
    expect((await boxOf(page, t)).x).toBeGreaterThan(600);
    await page.evaluate(() => window.__ink?.undo());
    expect((await boxOf(page, t)).x).toBe(600);
    await page.evaluate(() => window.__ink?.undo());
    expect(await bt<Rec | null>(page, "record", t)).toBeNull();
    expect(await bt<string[]>(page, "undoLabels")).toEqual([]);

    // Presentation only: every stored chunk is still there, identical.
    expect(await page.evaluate((i) => window.__ink?.chunks(i), id)).toEqual(chunksBefore);
    const [after] = await strokes(page);
    expect(after?.points).toEqual(stroke?.points);
  });
});

test.describe("custom-board: reference cards (WB-10)", () => {
  test.beforeEach(async ({ page }) => {
    await startTest(page);
    await page.evaluate(
      ([claim, snap]) => {
        window.__inkTest?.defineObject("Claim", claim, "Claim A");
        window.__inkTest?.defineObject("SourceSnapshot", snap, "Snapshot S");
      },
      [CLAIM, SNAP] as const,
    );
  });

  const display = (page: Page, id: string) =>
    page.evaluate((c) => window.__inkTest?.cardDisplay(c), id);

  test("card stores only the ref; its text is a disposable display read back from the DOM", async ({
    page,
  }) => {
    const card = await addCard(page, { kind: "Claim", id: CLAIM, mode: "follow" });
    const record = await page.evaluate((c) => window.__inkTest?.cardRecord(c), card);
    const json = JSON.stringify(record);
    expect(json).not.toContain("Claim A");
    expect(record).toMatchObject({
      kind: "card",
      ref: { kind: "Claim", id: CLAIM, mode: "follow" },
    });
    expect(Object.keys(record as object).sort()).toEqual([
      "box",
      "id",
      "kind",
      "locked",
      "parent",
      "ref",
    ]);
    expect(await display(page, card)).toEqual({ title: "Claim A", revision: 1 });
    // Editing the rendered text changes nothing canonical; the next render re-resolves.
    await page.evaluate((c) => {
      const el = document.querySelector(`[data-node-id="${c}"] .card-title`);
      if (el) el.textContent = "tampered";
    }, card);
    await page.evaluate((c) => window.__inkTest?.reviseObject(c, "Claim A v2"), CLAIM);
    expect(await display(page, card)).toEqual({ title: "Claim A v2", revision: 2 });
  });

  test("card follows a claim: after a bump it shows the new revision", async ({ page }) => {
    const card = await addCard(page, { kind: "Claim", id: CLAIM, mode: "follow" });
    expect(await display(page, card)).toEqual({ title: "Claim A", revision: 1 });
    expect(await page.evaluate((c) => window.__inkTest?.reviseObject(c, "Claim A v2"), CLAIM)).toBe(
      2,
    );
    expect(await display(page, card)).toEqual({ title: "Claim A v2", revision: 2 });
  });

  test("pinned claim card keeps its pinned revision after a bump", async ({ page }) => {
    const card = await addCard(page, { kind: "Claim", id: CLAIM, mode: "pinned", revision: 1 });
    await page.evaluate((c) => window.__inkTest?.reviseObject(c, "Claim A v2"), CLAIM);
    expect(await display(page, card)).toEqual({ title: "Claim A", revision: 1 });
    expect(await page.evaluate((c) => window.__inkTest?.cardRecord(c), card)).toMatchObject({
      ref: { mode: "pinned", revision: 1 },
    });
  });

  test("pinned immutable snapshot is pinned by ID with no revision", async ({ page }) => {
    const card = await addCard(page, { kind: "SourceSnapshot", id: SNAP, mode: "pinned" });
    expect(await display(page, card)).toEqual({ title: "Snapshot S", revision: null });
  });

  test("invalid refs are rejected: pinned claim without a revision, snapshot with one", async ({
    page,
  }) => {
    const thrown = (ref: Record<string, unknown>) =>
      page.evaluate((r) => {
        try {
          window.__inkTest?.addCard(r as never, { x: 0, y: 0 });
          return "no error";
        } catch (e) {
          return e instanceof Error ? e.name : String(e);
        }
      }, ref);
    expect(await thrown({ kind: "Claim", id: CLAIM, mode: "pinned" })).toBe(
      "InvalidReferenceError",
    );
    expect(await thrown({ kind: "SourceSnapshot", id: SNAP, mode: "pinned", revision: 1 })).toBe(
      "InvalidReferenceError",
    );
    expect(await thrown({ kind: "Claim", id: SNAP, mode: "follow" })).toBe("InvalidReferenceError");
  });
});

test.describe("custom-board: accessibility and editing", () => {
  test.beforeEach(async ({ page }) => {
    await startTest(page);
    await navigate(page);
  });

  test("WB13_keyboard_navigation: Tab and arrows walk reading order, Space selects, arrows move", async ({
    page,
  }) => {
    await page.evaluate((c) => {
      window.__inkTest?.defineObject("Claim", c, "Claim A");
    }, CLAIM);
    const t1 = await bt<string>(page, "addText", "first", { x: 100, y: 100 });
    const t2 = await bt<string>(page, "addText", "second", { x: 100, y: 200 });
    const card = await addCard(
      page,
      { kind: "Claim", id: CLAIM, mode: "follow" },
      { x: 100, y: 300 },
    );
    await bt(page, "renderNow");
    expect(await bt<string[]>(page, "readingOrder")).toEqual([t1, t2, card]);

    // Roving tabindex: exactly one Tab stop for the whole object layer.
    expect(await page.locator("[data-node-id][tabindex='0']").count()).toBe(1);
    await page.keyboard.press("Tab");
    expect(await bt<string | null>(page, "focusedId")).toBe(t1);
    await page.keyboard.press("Tab");
    expect(await bt<string | null>(page, "focusedId")).toBe(t2);
    await page.keyboard.press("ArrowDown");
    expect(await bt<string | null>(page, "focusedId")).toBe(card);
    await page.keyboard.press("Shift+Tab");
    expect(await bt<string | null>(page, "focusedId")).toBe(t2);
    await page.keyboard.press("ArrowUp");
    expect(await bt<string | null>(page, "focusedId")).toBe(t1);

    // Visible focus indicator and a label with type and state.
    const outline = await page.evaluate((id) => {
      const el = document.querySelector(`[data-node-id="${id}"]`);
      return el ? getComputedStyle(el).outlineWidth : null;
    }, t1);
    expect(outline).toBe("3px");
    expect(await page.locator(`[data-node-id="${card}"]`).getAttribute("aria-label")).toBe(
      "Card: Claim A, revision 1, following",
    );

    await page.keyboard.press("Space");
    expect(await bt<string[]>(page, "selection")).toEqual([t1]);
    await page.keyboard.press("ArrowRight");
    expect((await boxOf(page, t1)).x).toBe(110);
    await expect(page.locator(`[data-node-id="${t1}"]`)).toHaveAttribute("aria-label", /selected/);
  });

  test("ink is exposed to assistive tech only as a labeled count per frame", async ({ page }) => {
    await bt(page, "addFrame", "F", { x: 0, y: 0, w: 1200, h: 780 });
    await page.evaluate(() => window.__ink?.setMode("draw"));
    await replay(page, "rectangle-pen");
    await bt(page, "renderNow");
    const frame = page.locator('[data-node-id="F"]');
    await expect(frame).toHaveAttribute("aria-label", /1 ink stroke/);
    expect(await bt<number>(page, "inkCount", "F")).toBe(1);
    // No per-stroke DOM, canvas stays an unlabeled drawing surface.
    expect(await page.locator("[data-node-id]").count()).toBe(1);
  });

  test("edit commits on Enter, cancels on Escape, and is one undo step", async ({ page }) => {
    const t = await bt<string>(page, "addText", "hello", { x: 300, y: 300 });
    await bt(page, "renderNow");
    expect(await bt<boolean>(page, "edit", t)).toBe(true);
    const area = page.locator("textarea.text-editor");
    await expect(area).toBeFocused();
    await area.fill("hello world");
    await page.keyboard.press("Enter");
    await expect(area).toHaveCount(0);
    expect((await rec(page, t)).text).toBe("hello world");

    await bt(page, "edit", t);
    await area.fill("discarded");
    await page.keyboard.press("Escape");
    await expect(area).toHaveCount(0);
    expect((await rec(page, t)).text).toBe("hello world");

    // Keyboard route: focus the node, Enter opens the editor.
    await bt(page, "renderNow");
    await page.locator(`[data-node-id="${t}"]`).focus();
    await page.keyboard.press("Enter");
    await expect(area).toBeVisible();
    await page.keyboard.press("Escape");

    await bt(page, "undo");
    expect((await rec(page, t)).text).toBe("hello");
  });

  test("IME composition: Enter and Escape during composition do not commit or cancel", async ({
    page,
  }) => {
    const t = await bt<string>(page, "addText", "x", { x: 300, y: 300 });
    await bt(page, "renderNow");
    await bt(page, "edit", t);
    const area = page.locator("textarea.text-editor");
    await area.fill("");
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Input.imeSetComposition", {
      text: "にほ",
      selectionStart: 2,
      selectionEnd: 2,
    });
    expect((await bt<{ composing: boolean }>(page, "editor")).composing).toBe(true);
    // A real IME sends Enter/Escape as composing keydowns that the browser consumes; Playwright's
    // keyboard cannot mark them composing, so dispatch those events directly.
    await area.evaluate((el) => {
      for (const key of ["Enter", "Escape"]) {
        el.dispatchEvent(new KeyboardEvent("keydown", { key, isComposing: true, bubbles: true }));
      }
    });
    expect((await bt<{ open: boolean }>(page, "editor")).open).toBe(true);
    expect((await rec(page, t)).text).toBe("x");
    // Finish the composition, then Enter commits the composed text.
    await cdp.send("Input.insertText", { text: "日本" });
    await expect
      .poll(async () => (await bt<{ composing: boolean }>(page, "editor")).composing)
      .toBe(false);
    await page.keyboard.press("Enter");
    await expect(area).toHaveCount(0);
    expect((await rec(page, t)).text).toBe("日本");
  });
});

test.describe("custom-board: mid-stroke backpressure (synthetic input)", () => {
  /**
   * Synthetic PointerEvents prove the capture/recorder path, not hardware pen behaviour. Each
   * pointermove carries 100 coalesced samples; attempted counts samples, not dispatches.
   * This keeps the 50,000-point budget test from measuring repeated whole-stroke redraws.
   * Idle gaps between batches only let the recorder's own flush and failure timers run.
   */
  test("BACKPRESSURE_midstroke: accepted points are all preserved, refused ones are not stored", async ({
    page,
  }) => {
    await ready(page, "/?test=1&fast=1");
    await page.evaluate(() => {
      if (window.__inkTest) window.__inkTest.faults.failAppends = 1_000_000;
    });

    const run = await page.evaluate(async () => {
      const ink = window.__ink;
      const surface = document.querySelector("[data-ink-surface]");
      if (!ink || !(surface instanceof HTMLElement)) throw new Error("hook or surface missing");
      const rect = surface.getBoundingClientRect();
      const sample = (type: string, i: number) =>
        new PointerEvent(type, {
          pointerId: 91,
          pointerType: "pen",
          isPrimary: true,
          bubbles: true,
          cancelable: true,
          clientX: rect.left + 100 + (i % 600),
          clientY: rect.top + 100 + (Math.floor(i / 600) % 400),
          pressure: 0.4,
          button: type === "pointermove" ? -1 : 0,
          buttons: type === "pointerup" ? 0 : 1,
        });
      const fire = (type: string, i: number, count = 1) => {
        const event = sample(type, i);
        if (count > 1) {
          const samples = Array.from({ length: count }, (_, offset) =>
            sample(type, i - count + 1 + offset),
          );
          Object.defineProperty(event, "getCoalescedEvents", { value: () => samples });
        }
        surface.dispatchEvent(event);
      };
      const gap = () => new Promise<void>((r) => setTimeout(r, 60));
      ink.setMode("draw");
      fire("pointerdown", 0);
      let attempted = 1;
      let softAt: number | null = null;
      let pausedAt: number | null = null;
      let maxUnsaved = 0;
      for (let i = 100; i < 80_000 && pausedAt === null; i += 100) {
        fire("pointermove", i, 100);
        attempted += 100;
        if (i % 500 === 0) {
          const s = ink.status();
          maxUnsaved = Math.max(maxUnsaved, s.unsavedPoints);
          if (softAt === null && s.nearLimit) softAt = s.unsavedPoints;
          if (s.capturePaused) pausedAt = attempted;
        }
        if (i % 10_000 === 0) await gap();
      }
      // Exact figures after the loop, then keep sending points to a paused recorder.
      const afterPause = ink.status();
      const attemptedAtPause = attempted;
      for (let i = 0; i < 2_000; i++) {
        fire("pointermove", attempted++);
      }
      const stillPaused = ink.status();
      fire("pointerup", attempted);
      return {
        attemptedAtPause,
        attemptedTotal: attempted,
        softAt,
        maxUnsaved,
        afterPause,
        stillPaused,
      };
    });

    // Attempted is not accepted: the recorder refused the points past the hard limit.
    expect(run.softAt).not.toBeNull();
    expect(run.softAt).toBeGreaterThanOrEqual(40_000);
    expect(run.afterPause.capturePaused).toBe(true);
    expect(run.afterPause.unsavedPoints).toBeLessThanOrEqual(50_000);
    expect(run.afterPause.unsavedPoints).toBeLessThan(run.attemptedTotal);
    const accepted = run.afterPause.unsavedPoints;
    expect(accepted).toBe(50_000);
    // Points sent after the pause are refused, never accepted.
    expect(run.stillPaused.unsavedPoints).toBe(accepted);

    // The visible status, a refused new stroke, and the failed state.
    await expect.poll(async () => (await status(page))?.state).toBe("failed");
    await expect(page.locator(".ink-save-status")).toHaveAttribute("data-warning", "true");
    await expect(page.getByTestId("save-status")).toContainText(/capture paused/i);
    await expect(page.getByTestId("save-status")).toContainText(/unsaved ink/i);
    await pointer(page, "pointerdown", { id: 92, kind: "pen", x: 50, y: 50 });
    await pointer(page, "pointerup", { id: 92, kind: "pen", x: 50, y: 50 });
    expect(await page.evaluate(() => window.__ink?.inking())).toBe(false);
    const refused = await status(page);
    expect(refused?.unsavedStrokes).toBe(1);
    expect(refused?.unsavedPoints).toBe(accepted);

    // Every accepted point is still in the unsaved (memory) view, in order, once. The terminal
    // state is only QUEUED: the store holds nothing for this stroke yet.
    const queued = await page.evaluate(() => {
      const unsaved = window.__ink?.exportUnsaved() ?? [];
      const only = unsaved[0];
      const chunks = [...(only?.chunks ?? [])].sort((a, b) => a.index - b.index);
      const points = chunks.flatMap((c) => [...c.points]);
      (window as unknown as { accepted: unknown }).accepted = points;
      return {
        strokes: unsaved.length,
        terminal: only?.terminal ?? null,
        indexes: chunks.map((c) => c.index),
        count: points.length,
      };
    });
    expect(queued.strokes).toBe(1);
    expect(queued.terminal).toBe("interrupted");
    expect(queued.count).toBe(accepted);
    expect(queued.indexes).toEqual(queued.indexes.map((_, i) => i));
    expect(await strokes(page)).toHaveLength(0);
    expect(await page.evaluate(() => window.__inkTest?.injected().length)).toBeGreaterThan(0);

    // Retry with a healthy store: the terminal state becomes durable.
    await page.evaluate(() => {
      if (window.__inkTest) window.__inkTest.faults.failAppends = 0;
    });
    await page.getByRole("button", { name: "Retry saving" }).click();
    await page.evaluate(() => window.__ink?.idle());
    await expect.poll(async () => (await status(page))?.state).toBe("saved");

    const [stored, ...rest] = await strokes(page);
    expect(rest).toHaveLength(0);
    expect(stored?.head.end_state).toBe("interrupted");
    // Stored == accepted exactly: not the attempted count, no duplicates, same order and values.
    expect(stored?.points).toHaveLength(accepted);
    expect(stored?.points.length).toBeLessThan(run.attemptedTotal);
    const identical = await page.evaluate(async (id) => {
      const want = (window as unknown as { accepted: unknown[] }).accepted;
      const all = (await window.__ink?.strokes()) ?? [];
      const got = all.find((s) => s.head.stroke_id === id)?.points ?? [];
      return (
        got.length === want.length &&
        got.every((p, i) => JSON.stringify(p) === JSON.stringify(want[i]))
      );
    }, stored?.head.stroke_id ?? "");
    expect(identical).toBe(true);
    const chunks = await page.evaluate(
      (id) => window.__ink?.chunks(id) ?? [],
      stored?.head.stroke_id ?? "",
    );
    expect(chunks.map((c) => c.index)).toEqual(chunks.map((_, i) => i));
    expect(chunks.reduce((n, c) => n + c.points.length, 0)).toBe(accepted);

    // Recovered: warning cleared, nothing unsaved, capture accepts a new stroke again.
    const after = await status(page);
    expect(after).toMatchObject({ capturePaused: false, unsavedPoints: 0 });
    await expect(page.locator(".ink-save-status")).toHaveAttribute("data-warning", "false");
    await drag(page, "pen", 93, { x: 300, y: 300 }, { x: 340, y: 320 });
    await page.evaluate(() => window.__ink?.idle());
    expect(await strokes(page)).toHaveLength(2);
    // The only errors are the expected save-failure notice(s) from the injected faults.
    const errors = await page.evaluate(() => window.__ink?.errors() ?? []);
    expect(errors.length).toBeGreaterThan(0);
    for (const e of errors) expect(e).toMatch(/^SaveFailedError: .*injected fault/);
  });
});
