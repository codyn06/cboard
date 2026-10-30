import type { InkPoint } from "@cboard/ink";

/**
 * Rectangle cleanup as separate layers over untouched original ink (WB-06, WB-07, T2):
 * recognition candidate, fitted geometry, and which layer is active. No layer holds or
 * modifies stroke points; "Show original" renders the stored points themselves.
 */
export interface RecognitionCandidate {
  kind: "rectangle";
  /**
   * Informational fit quality in [0,1]: 1 when every point lies on the fitted outline.
   * Never compared to a threshold here; applying is always an explicit user action (D12).
   */
  score: number;
}

export interface RectangleFit {
  kind: "rectangle";
  x: number;
  y: number;
  width: number;
  height: number;
}

export type ActiveLayer = "original" | "fitted";

export interface CleanupLayers {
  candidate: RecognitionCandidate | null;
  fitted: RectangleFit | null;
  active: ActiveLayer;
}

const EMPTY: CleanupLayers = Object.freeze({ candidate: null, fitted: null, active: "original" });

export function fitRectangle(points: readonly InkPoint[]): RectangleFit {
  if (points.length === 0) throw new Error("cannot fit an empty stroke");
  const xs = points.map((p) => p.x);
  const ys = points.map((p) => p.y);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  return { kind: "rectangle", x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
}

export function recognizeRectangle(points: readonly InkPoint[]): RecognitionCandidate {
  const fit = fitRectangle(points);
  const diagonal = Math.hypot(fit.width, fit.height);
  if (diagonal === 0) return { kind: "rectangle", score: 0 };
  const right = fit.x + fit.width;
  const bottom = fit.y + fit.height;
  const meanEdgeDistance =
    points.reduce(
      (sum, p) => sum + Math.min(p.x - fit.x, right - p.x, p.y - fit.y, bottom - p.y),
      0,
    ) / points.length;
  return { kind: "rectangle", score: Math.max(0, 1 - meanEdgeDistance / (0.1 * diagonal)) };
}

type Change = { strokeId: string; before: CleanupLayers };

/** Per-board cleanup state with one undo step per explicit command. */
export class CleanupSession {
  private readonly layers = new Map<string, CleanupLayers>();
  private readonly undoStack: Change[] = [];

  of(strokeId: string): CleanupLayers {
    return this.layers.get(strokeId) ?? EMPTY;
  }

  /** Replaces the recognition candidate; changes nothing visible, so it is not an undo step. */
  recognize(strokeId: string, points: readonly InkPoint[]): RecognitionCandidate {
    const candidate = recognizeRectangle(points);
    this.layers.set(strokeId, { ...this.of(strokeId), candidate });
    return candidate;
  }

  /** Explicit cleanup: shows a fitted rectangle in place of the original. One undo step. */
  apply(strokeId: string, points: readonly InkPoint[]): RectangleFit {
    const fitted = fitRectangle(points);
    this.change(strokeId, { ...this.of(strokeId), fitted, active: "fitted" });
    return fitted;
  }

  /** Shows the untouched original ink again; the fitted layer is kept for re-showing. */
  showOriginal(strokeId: string): void {
    if (this.of(strokeId).active === "original") return;
    this.change(strokeId, { ...this.of(strokeId), active: "original" });
  }

  undo(): string | null {
    const last = this.undoStack.pop();
    if (!last) return null;
    this.layers.set(last.strokeId, last.before);
    return last.strokeId;
  }

  private change(strokeId: string, next: CleanupLayers): void {
    this.undoStack.push({ strokeId, before: this.of(strokeId) });
    this.layers.set(strokeId, next);
  }
}
