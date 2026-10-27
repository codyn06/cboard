import { CaptureUpdateAction, convertToExcalidrawElements } from "@excalidraw/excalidraw";
import type { ExcalidrawElement } from "@excalidraw/excalidraw/element/types";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import type { ExcalidrawInkAdapter } from "./adapter.js";

/** Plain-data view of a scene element, for assertions from Playwright. */
export interface ElementInfo {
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
  boundElements: readonly { id: string; type: string }[] | null;
  startBinding: { elementId: string } | null;
  endBinding: { elementId: string } | null;
  originalText: string | null;
  points: readonly (readonly [number, number])[] | null;
  pressures: readonly number[] | null;
  strokeStyle: string;
}

/**
 * `window.__excalidrawTest`: Excalidraw-specific helpers for the INV-2 boundary and card
 * tests. Installed only in dev builds with `?test=1` (never in production output).
 */
export interface ExcalidrawTestHook {
  elements(): ElementInfo[];
  reverts(): readonly string[];
  /** A native, history-recorded edit of any element (what a user tool or plugin could do). */
  mutate(id: string, patch: Record<string, unknown>): void;
  /** An arrow natively bound to two existing elements; returns its id. */
  connect(fromId: string, toId: string): string;
  /** Clipboard JSON for a freedraw copy of stored ink under a foreign id. */
  clipboardJson(strokeId: string): string;
  /** `.excalidraw` file JSON holding that freedraw copy and a plain rectangle. */
  sceneFileJson(strokeId: string): string;
  /** Overwrites a card's cached text element (a user typing into the cache). */
  setText(textId: string, text: string): void;
}

declare global {
  interface Window {
    __excalidrawTest?: ExcalidrawTestHook;
  }
}

const info = (e: ExcalidrawElement): ElementInfo => {
  const linear = e as unknown as {
    startBinding?: { elementId: string } | null;
    endBinding?: { elementId: string } | null;
    points?: readonly (readonly [number, number])[];
    pressures?: readonly number[];
  };
  return {
    id: e.id,
    type: e.type,
    x: e.x,
    y: e.y,
    width: e.width,
    height: e.height,
    isDeleted: e.isDeleted,
    locked: e.locked,
    customData: e.customData ?? null,
    containerId: "containerId" in e ? e.containerId : null,
    boundElements: e.boundElements,
    startBinding: linear.startBinding ?? null,
    endBinding: linear.endBinding ?? null,
    originalText: e.type === "text" ? e.originalText : null,
    points: linear.points ?? null,
    pressures: linear.pressures ?? null,
    strokeStyle: e.strokeStyle,
  };
};

export function installExcalidrawTestHook(
  api: ExcalidrawImperativeAPI,
  adapter: ExcalidrawInkAdapter,
): ExcalidrawTestHook {
  const all = () => api.getSceneElementsIncludingDeleted();
  const get = (id: string) => {
    const e = all().find((x) => x.id === id);
    if (!e) throw new Error(`no element ${id}`);
    return e;
  };
  const foreign = (strokeId: string) => {
    const e = adapter.foreignFreedraw(strokeId);
    if (!e) throw new Error(`no ink element for ${strokeId}`);
    return e;
  };
  const hook: ExcalidrawTestHook = {
    elements: () => all().map(info),
    reverts: () => adapter.reverts,
    mutate: (id, patch) => {
      const next = all().map((e) =>
        e.id === id
          ? { ...e, ...patch, version: e.version + 1, versionNonce: e.versionNonce + 1 }
          : e,
      );
      api.updateScene({
        elements: next,
        captureUpdate: CaptureUpdateAction.IMMEDIATELY,
      });
    },
    connect: (fromId, toId) => {
      const a = get(fromId);
      const b = get(toId);
      const centre = (e: ExcalidrawElement) => ({ x: e.x + e.width / 2, y: e.y + e.height / 2 });
      // Where the centre-to-centre line leaves rectangle `e` (toward `to`).
      const edge = (e: ExcalidrawElement, to: { x: number; y: number }) => {
        const c = centre(e);
        const dx = to.x - c.x;
        const dy = to.y - c.y;
        const t = Math.min(
          dx === 0 ? Infinity : e.width / 2 / Math.abs(dx),
          dy === 0 ? Infinity : e.height / 2 / Math.abs(dy),
        );
        return { x: c.x + dx * t, y: c.y + dy * t };
      };
      const start = edge(a, centre(b));
      const end = edge(b, centre(a));
      const [created] = convertToExcalidrawElements([
        {
          type: "arrow",
          x: start.x,
          y: start.y,
          points: [
            [0, 0],
            [end.x - start.x, end.y - start.y],
          ],
        } as never,
      ]);
      if (created?.type !== "arrow") throw new Error("arrow was not created");
      // Native binding fields, as Excalidraw's own arrow tool writes them: the elements are
      // bound by id, so moving a card moves the arrow end.
      const arrow = {
        ...created,
        startBinding: { elementId: a.id, focus: 0, gap: 1 },
        endBinding: { elementId: b.id, focus: 0, gap: 1 },
      } as unknown as ExcalidrawElement;
      const bind = (e: ExcalidrawElement): ExcalidrawElement => ({
        ...e,
        boundElements: [...(e.boundElements ?? []), { id: arrow.id, type: "arrow" }],
        version: e.version + 1,
        versionNonce: e.versionNonce + 1,
      });
      api.updateScene({
        elements: [...all().map((e) => (e.id === a.id || e.id === b.id ? bind(e) : e)), arrow],
        captureUpdate: CaptureUpdateAction.IMMEDIATELY,
      });
      return arrow.id;
    },
    clipboardJson: (strokeId) =>
      JSON.stringify({ type: "excalidraw/clipboard", elements: [foreign(strokeId)], files: {} }),
    sceneFileJson: (strokeId) =>
      JSON.stringify({
        type: "excalidraw",
        version: 2,
        source: "cboard-test",
        elements: [
          foreign(strokeId),
          ...convertToExcalidrawElements([
            { type: "rectangle", id: "imported-rect", x: 40, y: 40, width: 80, height: 50 },
          ]),
        ],
        appState: {},
        files: {},
      }),
    setText: (textId, text) => {
      hook.mutate(textId, { text, originalText: text });
    },
  };
  window.__excalidrawTest = hook;
  return hook;
}
