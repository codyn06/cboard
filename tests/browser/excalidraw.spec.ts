import { FIXTURES } from "@cboard/ink-core";
import { expect, test, type Page } from "@playwright/test";
import { idbContract } from "./idb-contract.js";
import { inkContract, ready } from "./ink-contract.js";
import { inputContract } from "./input-contract.js";
import { perfCases } from "./perf-cases.js";
import { pointer } from "./pointer.js";

inkContract("excalidraw");
inputContract("excalidraw");
idbContract("excalidraw");
perfCases("excalidraw");

/** Plain-data element view from the dev-only Excalidraw hook (prototypes/excalidraw/src/dev-hook.ts). */
interface El {
  id: string;
  type: string;
  x: number;
  y: number;
  width: number;
  height: number;
  isDeleted: boolean;
  locked: boolean;
  customData: unknown;
  containerId: string | null;
  boundElements: { id: string; type: string }[] | null;
  startBinding: { elementId: string } | null;
  endBinding: { elementId: string } | null;
  originalText: string | null;
  points: [number, number][] | null;
  pressures: number[] | null;
  strokeStyle: string;
}

interface XTest {
  elements(): El[];
  reverts(): string[];
  mutate(id: string, patch: Record<string, unknown>): void;
  connect(fromId: string, toId: string): string;
  clipboardJson(strokeId: string): string;
  sceneFileJson(strokeId: string): string;
  setText(textId: string, text: string): void;
}

const xt = <R>(page: Page, method: keyof XTest, ...args: unknown[]): Promise<R> =>
  page.evaluate(
    ([m, a]) => {
      const t = (window as unknown as { __excalidrawTest?: Record<string, unknown> })
        .__excalidrawTest;
      const fn = t?.[m as string];
      if (typeof fn !== "function") throw new Error(`__excalidrawTest.${m as string} missing`);
      return (fn as (...x: unknown[]) => R)(...a);
    },
    [method, args] as const,
  );

const elements = (page: Page) => xt<El[]>(page, "elements");
const reverts = (page: Page) => xt<string[]>(page, "reverts");
const liveFreedraw = async (page: Page, ownIds = false) =>
  (await elements(page)).filter(
    (e) => e.type === "freedraw" && !e.isDeleted && e.id.startsWith("cboard-ink:") === ownIds,
  );

const draw = async (page: Page, name: string): Promise<void> => {
  await page.evaluate(async (n) => {
    const ink = window.__ink;
    if (!ink) throw new Error("hook missing");
    await ink.replay(n);
    await ink.idle();
  }, name);
};

const storedStrokes = (page: Page) => page.evaluate(() => window.__ink?.strokes() ?? []);

/** Hands mouse and touch to Excalidraw (a pen still inks) and focuses its canvas. */
async function navigate(page: Page): Promise<void> {
  await page.evaluate(() => window.__ink?.setMode("navigate"));
  await page.mouse.click(900, 700);
}

/** Stored points, the scene's ink element, and the layer shown all still match the store. */
async function expectInkIntact(page: Page, strokeId: string): Promise<void> {
  const [stored] = (await storedStrokes(page)).filter((s) => s.head.stroke_id === strokeId);
  const rendered = await page.evaluate((s) => window.__ink?.renderedPoints(s) ?? null, strokeId);
  expect(rendered).toHaveLength(stored?.points.length ?? -1);
  rendered?.forEach((p, i) => {
    expect(p.x).toBeCloseTo(stored?.points[i]?.x ?? NaN, 6);
    expect(p.y).toBeCloseTo(stored?.points[i]?.y ?? NaN, 6);
  });
  const el = (await elements(page)).find((e) => e.id === `cboard-ink:${strokeId}`);
  expect(el).toMatchObject({ locked: true });
}

const fixturePositions = (name: string) =>
  (FIXTURES.find((f) => f.name === name)?.events ?? []).flatMap((e) =>
    e.type === "pointerdown" ? [e.sample] : e.coalesced,
  );

test.describe("excalidraw: adapter specifics", () => {
  test("reload rebuilds the Excalidraw scene from ink-core IndexedDB alone", async ({ page }) => {
    await ready(page);
    await draw(page, "rectangle-pen");
    const before = await storedStrokes(page);
    const id = before[0]?.head.stroke_id ?? "";

    // Excalidraw keeps nothing of its own: no localStorage keys, only ink-core's database.
    const storage = await page.evaluate(async () => ({
      local: Object.keys(localStorage),
      dbs: (await indexedDB.databases()).map((d) => d.name),
    }));
    expect(storage).toEqual({ local: [], dbs: ["cboard-ink-prototype"] });

    await page.reload();
    await page.waitForFunction(() => window.__ink !== undefined);
    await page.evaluate(() => window.__ink?.ready());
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
    const [first] = await storedStrokes(page);

    // Navigate mode hands mouse and touch to Excalidraw; pan with the wheel; back to draw.
    await page.getByLabel(/Excalidraw tools/).check();
    expect(await page.evaluate(() => window.__ink?.mode())).toBe("navigate");
    await page.mouse.move(640, 400);
    await page.mouse.wheel(120, 80);
    await page.getByLabel(/Excalidraw tools/).uncheck();
    expect(await page.evaluate(() => window.__ink?.mode())).toBe("draw");

    await draw(page, "letter-O-pen");
    const all = await storedStrokes(page);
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

  test("touch ink turned pinch drives Excalidraw's camera (handover), synthetic", async ({
    page,
  }) => {
    await ready(page, "/?test=1");
    const before = await page.evaluate(() => window.__inkTest?.camera());
    await pointer(page, "pointerdown", { id: 71, kind: "touch", x: 600, y: 400 });
    await pointer(page, "pointermove", { id: 71, kind: "touch", x: 610, y: 400 });
    await pointer(page, "pointerdown", { id: 72, kind: "touch", x: 700, y: 400 });
    await pointer(page, "pointermove", { id: 72, kind: "touch", x: 900, y: 400 });
    const pinched = await page.evaluate(() => window.__inkTest?.camera());
    expect(pinched?.zoom).toBeGreaterThan((before?.zoom ?? 1) * 1.5);
    // One finger lifts: the other pans from the current camera, with no jump and no ink.
    await pointer(page, "pointerup", { id: 72, kind: "touch", x: 900, y: 400 });
    await pointer(page, "pointermove", { id: 71, kind: "touch", x: 610, y: 400 });
    const afterLift = await page.evaluate(() => window.__inkTest?.camera());
    expect(afterLift?.zoom).toBeCloseTo(pinched?.zoom ?? NaN, 6);
    await pointer(page, "pointerup", { id: 71, kind: "touch", x: 610, y: 400 });
    expect(await page.evaluate(() => window.__ink?.strokes().then((s) => s.length))).toBe(1);
  });
});

test.describe("excalidraw: INV-2 boundary (ink is immutable)", () => {
  test.beforeEach(async ({ page }) => {
    await ready(page, "/?test=1");
    await draw(page, "rectangle-pen");
  });

  test.afterEach(async ({ page }) => {
    expect(await page.evaluate(() => window.__ink?.errors() ?? [])).toEqual([]);
  });

  const nativeDrag = async (page: Page) => {
    await page.mouse.move(700, 500);
    await page.mouse.down();
    await page.mouse.move(760, 540, { steps: 5 });
    await page.mouse.move(820, 520, { steps: 5 });
    await page.mouse.up();
  };

  test("INV2_freedraw_shortcut_creates_no_authoritative_ink", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    await navigate(page);
    for (const key of ["p", "7"]) {
      await page.keyboard.press(key);
      await nativeDrag(page);
    }
    expect(await liveFreedraw(page)).toEqual([]);
    expect(await storedStrokes(page)).toHaveLength(1);
    await expectInkIntact(page, stroke?.head.stroke_id ?? "");
  });

  test("INV2_freedraw_toolbar_creates_no_authoritative_ink", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    await navigate(page);
    await page.getByTestId("toolbar-freedraw").click({ force: true });
    await nativeDrag(page);
    expect(await liveFreedraw(page)).toEqual([]);
    expect(await storedStrokes(page)).toHaveLength(1);
    await expectInkIntact(page, stroke?.head.stroke_id ?? "");
  });

  const pasteScript = (json: string) => {
    const dt = new DataTransfer();
    dt.setData("text/plain", json);
    document.dispatchEvent(
      new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }),
    );
  };

  test("INV2_paste_of_freedraw_json_is_blocked", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    await navigate(page);
    const total = (await elements(page)).length;
    const json = await xt<string>(page, "clipboardJson", id);
    await page.evaluate(pasteScript, json);
    // Two frames after the paste event: Excalidraw has handled it and onChange has run.
    await page.evaluate(
      () =>
        new Promise<void>((r) => {
          requestAnimationFrame(() => {
            requestAnimationFrame(() => {
              r();
            });
          });
        }),
    );
    expect(await liveFreedraw(page)).toEqual([]);
    expect((await elements(page)).length).toBe(total);

    // Positive control: the same path pastes a rectangle, so the block above is selective.
    const file = JSON.parse(await xt<string>(page, "sceneFileJson", id)) as {
      elements: unknown[];
    };
    const rect = JSON.stringify({
      type: "excalidraw/clipboard",
      elements: [file.elements[1]],
      files: {},
    });
    await page.evaluate(pasteScript, rect);
    await expect
      .poll(async () => (await elements(page)).filter((e) => e.type === "rectangle").length)
      .toBe(1);
    await expectInkIntact(page, id);
  });

  test("INV2_excalidraw_file_import_cannot_add_or_replace_ink", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    await navigate(page);
    const file = await xt<string>(page, "sceneFileJson", id);
    await page.evaluate((json) => {
      const dt = new DataTransfer();
      dt.items.add(
        new File([json], "board.excalidraw", { type: "application/vnd.excalidraw+json" }),
      );
      const target = document.querySelector(".excalidraw") ?? document.body;
      target.dispatchEvent(
        new DragEvent("drop", {
          dataTransfer: dt,
          clientX: 600,
          clientY: 400,
          bubbles: true,
          cancelable: true,
        }),
      );
    }, file);
    // The import itself works (its rectangle arrives, under a new id); the freedraw in it does
    // not stay, and the import's scene replacement did not take the stored ink with it.
    await expect
      .poll(async () => (await elements(page)).filter((e) => e.type === "rectangle").length)
      .toBe(1);
    await expect.poll(async () => (await liveFreedraw(page)).length).toBe(0);
    const log = await reverts(page);
    expect(log.some((r) => r.startsWith("foreign freedraw"))).toBe(true);
    expect(log.some((r) => r.startsWith("missing ink element"))).toBe(true);
    await expectInkIntact(page, id);
    expect(await storedStrokes(page)).toHaveLength(1);
  });

  test("INV2_undo_redo_after_cleanup_never_touches_ink", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    await navigate(page);
    // A native, history-recorded action first, so undo/redo has something real to undo.
    await page.keyboard.press("r");
    await nativeDrag(page);
    const native = () =>
      elements(page).then((els) => els.filter((e) => e.type === "rectangle" && !e.isDeleted));
    await expect
      .poll(async () => (await native()).filter((e) => !e.id.startsWith("cboard")).length)
      .toBe(1);

    await page.evaluate((s) => window.__ink?.applyCleanup(s), id);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("fitted");

    await page.keyboard.press("ControlOrMeta+z");
    await expect
      .poll(async () => (await native()).filter((e) => !e.id.startsWith("cboard")).length)
      .toBe(0);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("fitted");
    await page.keyboard.press("ControlOrMeta+Shift+z");
    await expect
      .poll(async () => (await native()).filter((e) => !e.id.startsWith("cboard")).length)
      .toBe(1);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("fitted");

    await page.evaluate((s) => window.__ink?.showOriginal(s), id);
    expect(await page.evaluate((s) => window.__ink?.renderedLayer(s), id)).toBe("original");
    await expectInkIntact(page, id);
    expect(await page.evaluate((s) => window.__ink?.layers(s).fitted !== null, id)).toBe(true);
  });

  test("INV2_native_edits_of_locked_ink_are_reverted", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    const elId = `cboard-ink:${id}`;
    await navigate(page);

    // UI paths: select all, delete, and drag across the stroke. Locked elements ignore them.
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.press("Delete");
    await page.mouse.move(300, 300);
    await page.mouse.down();
    await page.mouse.move(420, 380, { steps: 6 });
    await page.mouse.up();
    await expectInkIntact(page, id);

    // Programmatic native edits (what any extension or the imperative API could do).
    const original = (await elements(page)).find((e) => e.id === elId);
    const before = (await reverts(page)).length;
    for (const patch of [
      { x: (original?.x ?? 0) + 50 },
      { isDeleted: true },
      { locked: false },
      { points: [[0, 0]] },
      { width: 3 },
    ]) {
      await xt(page, "mutate", elId, patch);
      await expect.poll(async () => (await reverts(page)).length).toBeGreaterThan(before);
      const el = (await elements(page)).find((e) => e.id === elId);
      expect(el).toMatchObject({
        x: original?.x,
        isDeleted: false,
        locked: true,
        width: original?.width,
      });
      await expectInkIntact(page, id);
    }
    await expectInkIntact(page, id);
    expect(await storedStrokes(page)).toHaveLength(1);
  });

  test("INV2_interior_point_pressure_and_style_edits_are_reverted", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    const elId = `cboard-ink:${id}`;
    const storedBefore = JSON.stringify(await storedStrokes(page));
    await navigate(page);
    const original = (await elements(page)).find((e) => e.id === elId);
    const pts = original?.points ?? [];
    expect(pts.length).toBeGreaterThan(2);
    const mid = Math.floor(pts.length / 2);
    const interior = pts.map((p, i): [number, number] => (i === mid ? [p[0] + 3, p[1] - 3] : p));
    const cases: { name: string; patch: Record<string, unknown> }[] = [
      { name: "points", patch: { points: interior } },
      { name: "strokeStyle", patch: { strokeStyle: "dashed" } },
    ];
    if (original?.pressures?.length) {
      const pr = original.pressures.map((v, i) => (i === mid ? v + 0.25 : v));
      cases.push({ name: "pressures", patch: { pressures: pr } });
    }
    for (const c of cases) {
      const before = (await reverts(page)).length;
      await xt(page, "mutate", elId, c.patch);
      await expect.poll(async () => (await reverts(page)).length).toBeGreaterThan(before);
      expect((await reverts(page)).at(-1)).toContain(`${c.name} differed`);
      const el = (await elements(page)).find((e) => e.id === elId);
      expect(el?.points).toEqual(original?.points);
      expect(el?.pressures).toEqual(original?.pressures);
      expect(el?.strokeStyle).toBe(original?.strokeStyle);
      await expectInkIntact(page, id);
    }
    expect(JSON.stringify(await storedStrokes(page))).toBe(storedBefore);
  });

  test("INV2_native_delete_of_locked_ink_is_healed", async ({ page }) => {
    const [stroke] = await storedStrokes(page);
    const id = stroke?.head.stroke_id ?? "";
    const elId = `cboard-ink:${id}`;
    await navigate(page);
    // Deleting it outright from the scene array is also healed.
    await xt(page, "mutate", elId, { isDeleted: true });
    await expectInkIntact(page, id);
    expect(await storedStrokes(page)).toHaveLength(1);
  });
});

test.describe("excalidraw: reference-backed cards", () => {
  const CLAIM = "00000000-0000-4000-8000-0000000000c1";
  const SNAP = "00000000-0000-4000-8000-0000000000a1";

  test.beforeEach(async ({ page }) => {
    await ready(page, "/?test=1");
    await page.evaluate(
      ([claim, snap]) => {
        window.__inkTest?.defineObject("Claim", claim, "Claim A");
        window.__inkTest?.defineObject("SourceSnapshot", snap, "Snapshot S");
      },
      [CLAIM, SNAP] as const,
    );
  });

  const add = (page: Page, ref: Record<string, unknown>, at = { x: 200, y: 200 }) =>
    page.evaluate(
      ([r, p]) =>
        window.__inkTest?.addCard(
          r as unknown as Parameters<NonNullable<Window["__inkTest"]>["addCard"]>[0],
          p,
        ) ?? "",
      [ref, at] as const,
    );
  const display = (page: Page, id: string) =>
    page.evaluate((c) => window.__inkTest?.cardDisplay(c), id);

  test("card follows a claim: after a bump it shows the new revision", async ({ page }) => {
    const card = await add(page, { kind: "Claim", id: CLAIM, mode: "follow" });
    expect(await display(page, card)).toEqual({ title: "Claim A", revision: 1 });
    expect(await page.evaluate((c) => window.__inkTest?.reviseObject(c, "Claim A v2"), CLAIM)).toBe(
      2,
    );
    expect(await display(page, card)).toEqual({ title: "Claim A v2", revision: 2 });
  });

  test("pinned claim card keeps its pinned revision after a bump", async ({ page }) => {
    const card = await add(page, { kind: "Claim", id: CLAIM, mode: "pinned", revision: 1 });
    await page.evaluate((c) => window.__inkTest?.reviseObject(c, "Claim A v2"), CLAIM);
    expect(await display(page, card)).toEqual({ title: "Claim A", revision: 1 });
  });

  test("pinned immutable snapshot is pinned by ID alone", async ({ page }) => {
    const card = await add(page, { kind: "SourceSnapshot", id: SNAP, mode: "pinned" });
    expect(await display(page, card)).toEqual({ title: "Snapshot S", revision: null });
    const thrown = async (ref: Record<string, unknown>) =>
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
  });

  test("a card stores the ref only; the text is a rewritten display cache", async ({ page }) => {
    const ref = { kind: "Claim", id: CLAIM, mode: "follow" };
    const card = await add(page, ref);
    const record = await page.evaluate((c) => window.__inkTest?.cardRecord(c), card);
    expect(record).toEqual({ ref });
    expect(JSON.stringify(record)).not.toContain("Claim A");

    // Typing into the cache cannot change what the card claims: it is rewritten.
    const rect = (await elements(page)).find((e) => e.id === card);
    const textId = rect?.boundElements?.find((b) => b.type === "text")?.id ?? "";
    await xt(page, "setText", textId, "tampered");
    await expect.poll(() => display(page, card)).toEqual({ title: "Claim A", revision: 1 });
    expect(await page.evaluate((c) => window.__inkTest?.cardRecord(c), card)).toEqual({ ref });
  });

  test("WB09_bound_connector_follows_card_move_and_stays_visual", async ({ page }) => {
    const a = await add(page, { kind: "Claim", id: CLAIM, mode: "follow" }, { x: 200, y: 200 });
    const b = await add(page, { kind: "Claim", id: CLAIM, mode: "follow" }, { x: 600, y: 200 });
    const arrowId = await xt<string>(page, "connect", a, b);
    const arrow = async () => (await elements(page)).find((e) => e.id === arrowId);
    const endOf = (e: El | undefined) => {
      const last = e?.points?.at(-1) ?? [0, 0];
      return { x: (e?.x ?? 0) + last[0], y: (e?.y ?? 0) + last[1] };
    };
    const before = await arrow();
    expect(before?.startBinding?.elementId).toBe(a);
    expect(before?.endBinding?.elementId).toBe(b);

    await navigate(page);
    const cam = await page.evaluate(() => window.__inkTest?.camera());
    const at = (x: number, y: number) => ({
      x: (x - (cam?.x ?? 0)) * (cam?.zoom ?? 1),
      y: (y - (cam?.y ?? 0)) * (cam?.zoom ?? 1),
    });
    const from = at(300, 235);
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x, from.y + 150, { steps: 8 });
    await page.mouse.up();

    const moved = (await elements(page)).find((e) => e.id === a);
    expect((moved?.y ?? 0) - 200).toBeGreaterThan(100);
    const after = await arrow();
    expect(after?.startBinding?.elementId).toBe(a);
    expect(after?.endBinding?.elementId).toBe(b);
    // The end stays attached to the unmoved card (Excalidraw re-aims it along that card's
    // edge); the start follows the moved card.
    const end = endOf(after);
    const target = (await elements(page)).find((e) => e.id === b);
    expect(end.x).toBeGreaterThan((target?.x ?? 0) - 5);
    expect(end.x).toBeLessThan((target?.x ?? 0) + (target?.width ?? 0) + 5);
    expect(end.y).toBeGreaterThan((target?.y ?? 0) - 5);
    expect(end.y).toBeLessThan((target?.y ?? 0) + (target?.height ?? 0) + 5);
    expect((after?.y ?? 0) - (before?.y ?? 0)).toBeGreaterThan(50);
    // WB-09: still just a drawn arrow: no ref, no record, nothing written to ink-core.
    expect(after?.customData).toBeNull();
    expect(await storedStrokes(page)).toEqual([]);
  });
});
