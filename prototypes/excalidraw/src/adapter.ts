import type { BoardView, FrameworkAdapter, RectangleFit, StoredStroke } from "@cboard/ink-core";
import { CaptureUpdateAction, hashString } from "@excalidraw/excalidraw";
import type {
  ExcalidrawElement,
  ExcalidrawFreeDrawElement,
  ExcalidrawRectangleElement,
} from "@excalidraw/excalidraw/element/types";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import type { CardLayer } from "./cards.js";

/**
 * Excalidraw 0.18.1's published .d.ts files import `@excalidraw/math`, which is not a
 * resolvable package, so its branded `LocalPoint` and `Radians` types are unresolved. Points
 * and angles are therefore built and read as plain numbers and cast at this boundary.
 */
type Pair = readonly [number, number];
type RenderedPoint = { x: number; y: number; pressure?: number };

/** Element ids derived from stroke ids; anything else in the scene is not ink. */
const ORIGINAL = "cboard-ink:";
const FITTED = "cboard-fit:";
export const isInk = (id: string): boolean => id.startsWith(ORIGINAL) || id.startsWith(FITTED);

/** Fields shared by every derived element. Locked so Excalidraw tools cannot edit them. */
function base(id: string, strokeId: string, version: number, key: string, hidden: boolean) {
  return {
    id,
    strokeColor: "#1e1e1e",
    backgroundColor: "transparent",
    fillStyle: "solid",
    strokeWidth: 2,
    strokeStyle: "solid",
    roundness: null,
    roughness: 0,
    opacity: 100,
    angle: 0,
    seed: hashString(id),
    version,
    versionNonce: hashString(`${id}|${key}`),
    index: null,
    isDeleted: hidden,
    groupIds: [],
    frameId: null,
    boundElements: null,
    updated: Date.now(),
    link: null,
    locked: true,
    customData: { cboard: "derived-view", strokeId },
  } as const;
}

/**
 * A freedraw view of the ORIGINAL layer, derived from the stored points. Excalidraw keeps
 * points relative to the element origin, so the origin is the first stored point.
 */
function originalElement(
  stroke: StoredStroke,
  version: number,
  key: string,
  hidden: boolean,
): ExcalidrawFreeDrawElement {
  const id = `${ORIGINAL}${stroke.head.stroke_id}`;
  const first = stroke.points[0];
  if (!first) throw new Error(`stroke ${stroke.head.stroke_id} has no points`);
  const points = stroke.points.map((p): Pair => [p.x - first.x, p.y - first.y]);
  const xs = points.map(([x]) => x);
  const ys = points.map(([, y]) => y);
  // Real pressure only when the sealed stroke says the device reported it (Q6). Otherwise
  // (constant 0.5, or still open) use Excalidraw's own mouse look: velocity-simulated width.
  // Either way only the rendered width differs; stored pressures are untouched.
  const real = stroke.head.pressure_reported === true;
  return {
    ...base(id, stroke.head.stroke_id, version, key, hidden),
    type: "freedraw",
    // Excalidraw widens freedraw outlines (perfect-freehand), so use its thinnest width.
    strokeWidth: 1,
    x: first.x,
    y: first.y,
    width: Math.max(...xs) - Math.min(...xs),
    height: Math.max(...ys) - Math.min(...ys),
    points,
    pressures: real ? stroke.points.map((p) => p.pressure) : [],
    simulatePressure: !real,
    lastCommittedPoint: null,
  } as unknown as ExcalidrawFreeDrawElement;
}

function fittedElement(
  strokeId: string,
  fit: RectangleFit,
  version: number,
  key: string,
  hidden: boolean,
): ExcalidrawRectangleElement {
  return {
    ...base(`${FITTED}${strokeId}`, strokeId, version, key, hidden),
    type: "rectangle",
    x: fit.x,
    y: fit.y,
    width: fit.width,
    height: fit.height,
  } as unknown as ExcalidrawRectangleElement;
}

interface Entry {
  /** Never handed to Excalidraw: the authoritative copy to restore from. */
  pristine: ExcalidrawElement;
  key: string;
  /** What the scene was given (Excalidraw may mutate this object in place). */
  given: ExcalidrawElement;
  /** `version|versionNonce` of the scene element last found identical to `pristine`. */
  verified: string | null;
}

/**
 * Substantive fields only: Excalidraw bumps `version` itself when it assigns fractional
 * indices on insertion, so a version change alone is not an edit.
 */
const COMPARED = [
  "isDeleted",
  "locked",
  "x",
  "y",
  "width",
  "height",
  "angle",
  "type",
  "strokeColor",
  "backgroundColor",
  "strokeWidth",
  "opacity",
  "fillStyle",
  "strokeStyle",
  "roughness",
  "link",
  "frameId",
] as const;

const sameList = (a: readonly unknown[] | null, b: readonly unknown[] | null): boolean => {
  const x = a ?? [];
  const y = b ?? [];
  return x.length === y.length && x.every((v, i) => JSON.stringify(v) === JSON.stringify(y[i]));
};

const samePairs = (a: readonly Pair[], b: readonly Pair[]): boolean =>
  a.length === b.length && a.every((p, i) => p[0] === b.at(i)?.[0] && p[1] === b.at(i)?.[1]);

const sameNumbers = (a: readonly number[], b: readonly number[]): boolean =>
  a.length === b.length && a.every((v, i) => v === b[i]);

const nonce = (): number => Math.floor(Math.random() * 2 ** 31);

/**
 * Renders ink-core's stored strokes as Excalidraw elements. Excalidraw elements are views
 * only: they are rebuilt from the store and never written back into ink-core (INV-2).
 * `reconcile` repairs compared projection fields from ink-core's strokes when a version
 * stamp changes, and removes freedraw elements that did not come from ink-core. A previously
 * verified stamp skips comparison; edits preserving that stamp can escape projection repair.
 */
export class ExcalidrawInkAdapter implements FrameworkAdapter {
  readonly name = "excalidraw";
  /** Most recently seen stroke, for the toolbar commands. */
  latest: string | null = null;
  /** Every boundary correction made, for tests and diagnostics. */
  readonly reverts: string[] = [];
  private readonly entries = new Map<string, Entry>();
  private cards: CardLayer | null = null;

  constructor(private readonly api: ExcalidrawImperativeAPI) {}

  attachCards(cards: CardLayer): void {
    this.cards = cards;
  }

  render(view: BoardView): void {
    const used = new Set<string>();
    const given: ExcalidrawElement[] = [];
    for (const stroke of view.strokes) {
      const strokeId = stroke.head.stroke_id;
      if (!this.entries.has(`${ORIGINAL}${strokeId}`)) this.latest = strokeId;
      if (stroke.points.length === 0) continue;
      const layers = view.layers(strokeId);
      const fittedShown = layers.active === "fitted" && layers.fitted !== null;
      const head = `${String(stroke.head.chunk_count)}|${stroke.head.end_state}|${String(stroke.points.length)}`;
      const originalId = `${ORIGINAL}${strokeId}`;
      used.add(originalId);
      given.push(
        this.derive(originalId, `${head}|${String(fittedShown)}`, (v, k) =>
          originalElement(stroke, v, k, fittedShown),
        ),
      );
      const fit = layers.fitted;
      if (fit) {
        const fitId = `${FITTED}${strokeId}`;
        used.add(fitId);
        const key = `${JSON.stringify(fit)}|${String(!fittedShown)}`;
        given.push(
          this.derive(fitId, key, (v, k) => fittedElement(strokeId, fit, v, k, !fittedShown)),
        );
      }
    }
    for (const id of this.entries.keys()) if (!used.has(id)) this.entries.delete(id);
    // Keep non-ink elements drawn with Excalidraw's own tools (ephemeral, not persisted).
    const others = this.api
      .getSceneElementsIncludingDeleted()
      .filter((e) => !isInk(e.id) && !(e.type === "freedraw" && !e.isDeleted));
    // Derived views are not Excalidraw history: its undo must never revert ink presentation.
    this.api.updateScene({
      elements: [...others, ...given],
      captureUpdate: CaptureUpdateAction.NEVER,
    });
  }

  /**
   * Called from Excalidraw's onChange. Restores any ink element Excalidraw changed, removes
   * freedraw elements that are not ink-core views, and repairs card display caches.
   */
  reconcile(elements: readonly ExcalidrawElement[]): void {
    const out: ExcalidrawElement[] = [];
    const seen = new Set<string>();
    let changed = false;
    for (const e of elements) {
      if (isInk(e.id)) {
        const entry = this.entries.get(e.id);
        if (!entry) {
          if (e.isDeleted) continue;
          this.reverts.push(`unknown ink element ${e.id} removed`);
          changed = true;
          continue;
        }
        seen.add(e.id);
        const field = this.difference(e, entry);
        if (field === null) {
          out.push(e);
        } else {
          this.reverts.push(`ink element ${e.id} restored from ink-core (${field} differed)`);
          out.push(this.restore(entry, e.version));
          changed = true;
        }
      } else if (e.type === "freedraw" && !e.isDeleted) {
        this.reverts.push(`foreign freedraw ${e.id} removed`);
        out.push({ ...e, isDeleted: true, version: e.version + 1, versionNonce: nonce() });
        changed = true;
      } else {
        out.push(e);
      }
    }
    for (const [id, entry] of this.entries) {
      if (seen.has(id)) continue;
      this.reverts.push(`missing ink element ${id} restored from ink-core`);
      out.push(this.restore(entry, entry.pristine.version));
      changed = true;
    }
    const repaired = this.cards?.repair(out) ?? null;
    if (!changed && !repaired) return;
    this.api.updateScene({
      elements: repaired ?? out,
      captureUpdate: CaptureUpdateAction.NEVER,
    });
  }

  /** Points exactly as Excalidraw's scene holds the original element, in scene coordinates. */
  renderedPoints(strokeId: string): readonly RenderedPoint[] | null {
    const element = this.api
      .getSceneElementsIncludingDeleted()
      .find((e) => e.id === `${ORIGINAL}${strokeId}`);
    if (element?.type !== "freedraw") return null;
    const points = element.points as unknown as readonly Pair[];
    return points.map(([x, y], i): RenderedPoint => {
      const pressure = element.simulatePressure ? undefined : element.pressures[i];
      const point = { x: element.x + x, y: element.y + y };
      return pressure === undefined ? point : { ...point, pressure };
    });
  }

  /** Which layer Excalidraw's scene currently shows (non-deleted elements only). */
  renderedLayer(strokeId: string): "original" | "fitted" | "none" {
    const shown = new Set(this.api.getSceneElements().map((e) => e.id));
    if (shown.has(`${FITTED}${strokeId}`)) return "fitted";
    if (shown.has(`${ORIGINAL}${strokeId}`)) return "original";
    return "none";
  }

  /** A freedraw copy of stored ink under a foreign id: what copy and paste would produce. */
  foreignFreedraw(strokeId: string): ExcalidrawElement | null {
    const entry = this.entries.get(`${ORIGINAL}${strokeId}`);
    if (!entry) return null;
    return {
      ...structuredClone(entry.pristine),
      id: `foreign-${strokeId}`,
      locked: false,
      isDeleted: false,
      customData: {},
    };
  }

  /**
   * First field where the scene's element differs from the pristine copy, or null if intact.
   * Compares the selected projection fields: the scalar and style fields in COMPARED,
   * roundness, groupIds, boundElements, customData, and for freedraw every point and every
   * pressure element-wise plus simulatePressure. An element whose `version|versionNonce` is
   * unchanged since its last full match is skipped. This relies on native edits changing the
   * stamp; mutations preserving it escape repair. A steady scene costs O(elements) per
   * change, not O(points).
   */
  private difference(e: ExcalidrawElement, entry: Entry): string | null {
    const stamp = `${String(e.version)}|${String(e.versionNonce)}`;
    if (entry.verified === stamp) return null;
    const found = this.deepDifference(e, entry.pristine);
    if (found === null) entry.verified = stamp;
    return found;
  }

  private deepDifference(e: ExcalidrawElement, p: ExcalidrawElement): string | null {
    for (const field of COMPARED) if (e[field] !== p[field]) return field;
    if (JSON.stringify(e.roundness) !== JSON.stringify(p.roundness)) return "roundness";
    if (!sameList(e.groupIds, p.groupIds)) return "groupIds";
    if (!sameList(e.boundElements, p.boundElements)) return "boundElements";
    if (JSON.stringify(e.customData ?? null) !== JSON.stringify(p.customData ?? null)) {
      return "customData";
    }
    if (e.type !== "freedraw" || p.type !== "freedraw") return null;
    if (e.simulatePressure !== p.simulatePressure) return "simulatePressure";
    const have = e.points as unknown as readonly Pair[];
    const want = p.points as unknown as readonly Pair[];
    if (!samePairs(have, want)) {
      return "points";
    }
    return sameNumbers(e.pressures, p.pressures) ? null : "pressures";
  }

  /** A fresh copy of the pristine element with a higher version, so the scene redraws it. */
  private restore(entry: Entry, atLeast: number): ExcalidrawElement {
    const version = Math.max(atLeast, entry.pristine.version) + 1;
    entry.pristine = { ...structuredClone(entry.pristine), version, versionNonce: nonce() };
    entry.given = structuredClone(entry.pristine);
    entry.verified = null;
    return entry.given;
  }

  /** Reuses the element while its inputs are unchanged; bumps `version` when they change. */
  private derive(
    id: string,
    key: string,
    build: (version: number, key: string) => ExcalidrawElement,
  ): ExcalidrawElement {
    const cached = this.entries.get(id);
    if (cached?.key === key) return cached.given;
    const element = build((cached?.pristine.version ?? 0) + 1, key);
    this.entries.set(id, {
      pristine: structuredClone(element),
      key,
      given: element,
      verified: null,
    });
    return element;
  }
}
