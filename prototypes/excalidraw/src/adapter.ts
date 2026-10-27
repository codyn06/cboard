import type { BoardView, FrameworkAdapter, RectangleFit, StoredStroke } from "@cboard/ink-core";
import { CaptureUpdateAction, hashString } from "@excalidraw/excalidraw";
import type {
  ExcalidrawElement,
  ExcalidrawFreeDrawElement,
  ExcalidrawRectangleElement,
} from "@excalidraw/excalidraw/element/types";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";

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
const isInk = (id: string): boolean => id.startsWith(ORIGINAL) || id.startsWith(FITTED);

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

/**
 * Renders ink-core's stored strokes as Excalidraw elements. Excalidraw elements are views
 * only: they are rebuilt from the store and never written back into ink-core (INV-2).
 */
export class ExcalidrawInkAdapter implements FrameworkAdapter {
  readonly name = "excalidraw";
  /** Most recently seen stroke, for the toolbar commands. */
  latest: string | null = null;
  private readonly derived = new Map<string, { key: string; element: ExcalidrawElement }>();

  constructor(private readonly api: ExcalidrawImperativeAPI) {}

  render(view: BoardView): void {
    const elements: ExcalidrawElement[] = [];
    for (const stroke of view.strokes) {
      const strokeId = stroke.head.stroke_id;
      if (!this.derived.has(`${ORIGINAL}${strokeId}`)) this.latest = strokeId;
      if (stroke.points.length === 0) continue;
      const layers = view.layers(strokeId);
      const fittedShown = layers.active === "fitted" && layers.fitted !== null;
      const head = `${String(stroke.head.chunk_count)}|${stroke.head.end_state}`;
      elements.push(
        this.derive(`${ORIGINAL}${strokeId}`, `${head}|${String(fittedShown)}`, (v, k) =>
          originalElement(stroke, v, k, fittedShown),
        ),
      );
      const fit = layers.fitted;
      if (fit) {
        const key = `${JSON.stringify(fit)}|${String(!fittedShown)}`;
        elements.push(
          this.derive(`${FITTED}${strokeId}`, key, (v, k) =>
            fittedElement(strokeId, fit, v, k, !fittedShown),
          ),
        );
      }
    }
    // Keep non-ink elements drawn with Excalidraw's own tools (ephemeral, not persisted).
    const others = this.api.getSceneElementsIncludingDeleted().filter((e) => !isInk(e.id));
    // Derived views are not Excalidraw history: its undo must never revert ink presentation.
    this.api.updateScene({
      elements: [...others, ...elements],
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

  /** Reuses the element while its inputs are unchanged; bumps `version` when they change. */
  private derive(
    id: string,
    key: string,
    build: (version: number, key: string) => ExcalidrawElement,
  ): ExcalidrawElement {
    const cached = this.derived.get(id);
    if (cached?.key === key) return cached.element;
    const element = build((cached?.element.version ?? 0) + 1, key);
    this.derived.set(id, { key, element });
    return element;
  }
}
