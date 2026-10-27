import type { Camera } from "@cboard/ink-core";

export interface Point {
  x: number;
  y: number;
}

/** 2D affine matrix in CSS/canvas order: [a, b, c, d, e, f]. */
export type Matrix = readonly [number, number, number, number, number, number];

export const MIN_ZOOM = 0.1;
export const MAX_ZOOM = 8;

const clampZoom = (z: number): number => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));

/**
 * The one board<->screen transform. Every layer (ink canvas, SVG, DOM) and ink-core's
 * toCanvas/toScreen use this matrix and its inverse, so a point means the same thing in all
 * of them. "Screen" is surface-relative CSS pixels; devicePixelRatio is never part of it
 * (it only scales canvas backing stores), so stored ink stays in board coordinates.
 * `{x, y}` is the board point at the surface's top-left corner (ink-core's Camera).
 */
export class BoardCamera {
  private state: Camera = { x: 0, y: 0, zoom: 1 };
  private readonly listeners = new Set<() => void>();

  /** `frozen`: true while ink-core captures a stroke; the transform must not change then. */
  constructor(private readonly frozen: () => boolean) {}

  get(): Camera {
    return { ...this.state };
  }

  get zoom(): number {
    return this.state.zoom;
  }

  /** Board -> screen: s = (b - origin) * zoom. */
  matrix(): Matrix {
    const { x, y, zoom } = this.state;
    return [zoom, 0, 0, zoom, -x * zoom, -y * zoom];
  }

  /** Screen -> board: b = s / zoom + origin. */
  inverse(): Matrix {
    const { x, y, zoom } = this.state;
    return [1 / zoom, 0, 0, 1 / zoom, x, y];
  }

  toScreen(bx: number, by: number): Point {
    const m = this.matrix();
    return { x: m[0] * bx + m[4], y: m[3] * by + m[5] };
  }

  toBoard(sx: number, sy: number): Point {
    const m = this.inverse();
    return { x: m[0] * sx + m[4], y: m[3] * sy + m[5] };
  }

  /** false when refused: the camera is frozen during a stroke, or the input is not finite. */
  set(next: Camera): boolean {
    if (this.frozen()) return false;
    if (![next.x, next.y, next.zoom].every(Number.isFinite) || next.zoom <= 0) return false;
    const zoom = clampZoom(next.zoom);
    const s = this.state;
    if (s.x === next.x && s.y === next.y && s.zoom === zoom) return true;
    this.state = { x: next.x, y: next.y, zoom };
    for (const l of this.listeners) l();
    return true;
  }

  panBy(dsx: number, dsy: number): boolean {
    const { x, y, zoom } = this.state;
    return this.set({ x: x - dsx / zoom, y: y - dsy / zoom, zoom });
  }

  /** Keeps `board` under the screen point `screen` at `zoom` (pinch and wheel anchoring). */
  anchor(board: Point, screen: Point, zoom: number): boolean {
    const z = clampZoom(zoom);
    return this.set({ x: board.x - screen.x / z, y: board.y - screen.y / z, zoom: z });
  }

  zoomAt(sx: number, sy: number, zoom: number): boolean {
    return this.anchor(this.toBoard(sx, sy), { x: sx, y: sy }, zoom);
  }

  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
}
