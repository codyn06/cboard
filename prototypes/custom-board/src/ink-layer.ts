import type { BoardView, FrameworkAdapter, InkPoint, RectangleFit } from "@cboard/ink-core";
import type { BoardCamera } from "./camera.js";
import { SpatialGrid, contains, segmentDistance, type Rect } from "./grid.js";

interface Entry {
  /** The stored original points this entry was built from (INV-2: never altered). */
  points: readonly InkPoint[];
  path: Path2D;
  bounds: Rect;
  fitted: RectangleFit | null;
  fitPath: Path2D | null;
  unsaved: boolean;
}

const INK = "#1f2937";
const UNSAVED = "#b45309";

/**
 * Layer 1: confirmed ink on a Canvas 2D. One Path2D per stroke, built once in board
 * coordinates and cached; a camera change redraws with one transform (camera matrix times
 * devicePixelRatio) and never rebuilds paths. The cache is disposable and rebuilt from the
 * stored points. Cleanup draws a fitted rectangle instead; the original points are kept.
 */
export class InkLayer implements FrameworkAdapter {
  readonly name = "custom-board";
  /** Bumped when any stroke is added or changes shape. */
  version = 0;
  private readonly entries = new Map<string, Entry>();
  private readonly grid = new SpatialGrid(256);
  private readonly listeners = new Set<() => void>();
  /**
   * Saved strokes rasterised once, in camera space. Rasterising ~2,000 strokes costs tens of
   * ms of main-thread time, which delays the save flush timer and its acknowledgement, so a
   * frame blits this bitmap and strokes only the few not in it. Rebuilt when the camera or
   * size changes or a stroke already in it changes.
   */
  private readonly base = document.createElement("canvas");
  private baseKey = "";
  private baseStale = false;
  private readonly baseIds = new Set<string>();

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private readonly camera: BoardCamera,
  ) {}

  onChange(listener: () => void): void {
    this.listeners.add(listener);
  }

  render(view: BoardView): void {
    let changed = false;
    for (const s of view.strokes) {
      const id = s.head.stroke_id;
      const layers = view.layers(id);
      const fitted = layers.active === "fitted" ? layers.fitted : null;
      const unsaved = view.unsaved.has(id);
      const entry = this.entries.get(id);
      if (entry?.points === s.points && entry.fitted === fitted && entry.unsaved === unsaved) {
        continue;
      }
      if (this.baseIds.delete(id)) this.baseStale = true;
      this.entries.set(id, this.build(s.points, fitted, unsaved));
      const bounds = this.entries.get(id)?.bounds;
      if (bounds) this.grid.set(id, bounds);
      changed = true;
    }
    if (changed) {
      this.version++;
      for (const l of this.listeners) l();
    }
  }

  private build(points: readonly InkPoint[], fitted: RectangleFit | null, unsaved: boolean): Entry {
    const path = new Path2D();
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    points.forEach((p, i) => {
      if (i === 0) path.moveTo(p.x, p.y);
      else path.lineTo(p.x, p.y);
      minX = Math.min(minX, p.x);
      minY = Math.min(minY, p.y);
      maxX = Math.max(maxX, p.x);
      maxY = Math.max(maxY, p.y);
    });
    if (points.length === 1 && points[0]) path.lineTo(points[0].x, points[0].y);
    let fitPath: Path2D | null = null;
    if (fitted) {
      fitPath = new Path2D();
      fitPath.rect(fitted.x, fitted.y, fitted.width, fitted.height);
    }
    const bounds = Number.isFinite(minX)
      ? { x: minX, y: minY, w: maxX - minX, h: maxY - minY }
      : { x: 0, y: 0, w: 0, h: 0 };
    return { points, path, bounds, fitted, fitPath, unsaved };
  }

  /** Points as held for the original layer (shown or not), for fidelity checks. */
  renderedPoints(strokeId: string): readonly InkPoint[] | null {
    return this.entries.get(strokeId)?.points ?? null;
  }

  renderedLayer(strokeId: string): "original" | "fitted" | "none" {
    const e = this.entries.get(strokeId);
    if (!e) return "none";
    return e.fitted ? "fitted" : "original";
  }

  has(strokeId: string): boolean {
    return this.entries.has(strokeId);
  }

  bounds(strokeId: string): Rect | null {
    return this.entries.get(strokeId)?.bounds ?? null;
  }

  get count(): number {
    return this.entries.size;
  }

  /** Strokes whose centre lies inside a box: the per-frame ink count shown to readers. */
  countIn(box: Rect): number {
    let n = 0;
    for (const id of this.grid.query(box)) {
      const b = this.entries.get(id)?.bounds;
      if (b && contains(box, b.x + b.w / 2, b.y + b.h / 2)) n++;
    }
    return n;
  }

  /** Exact hit: distance from the point to the stored polyline. */
  hit(x: number, y: number, tolerance: number): string | null {
    const area = { x: x - tolerance, y: y - tolerance, w: tolerance * 2, h: tolerance * 2 };
    for (const id of this.grid.query(area)) {
      const pts = this.entries.get(id)?.points ?? [];
      for (let i = 0; i < pts.length; i++) {
        const a = pts[i];
        const b = pts[i + 1] ?? a;
        if (a && b && segmentDistance(x, y, a.x, a.y, b.x, b.y) <= tolerance) return id;
      }
    }
    return null;
  }

  /** Redraws the visible strokes. DPR only sizes the backing store and scales the context. */
  draw(): void {
    const canvas = this.canvas;
    const dpr = window.devicePixelRatio;
    const cssW = canvas.clientWidth;
    const cssH = canvas.clientHeight;
    const bw = Math.round(cssW * dpr);
    const bh = Math.round(cssH * dpr);
    if (canvas.width !== bw) canvas.width = bw;
    if (canvas.height !== bh) canvas.height = bh;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2d context unavailable");
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, bw, bh);
    const m = this.camera.matrix();
    const z = this.camera.zoom;
    const c = this.camera.get();
    const visible = this.grid.query({ x: c.x, y: c.y, w: cssW / z, h: cssH / z });
    const key = [bw, bh, dpr, ...m].join(",");
    if (this.baseStale || key !== this.baseKey) {
      this.baseKey = key;
      this.baseStale = false;
      this.baseIds.clear();
      this.base.width = bw;
      this.base.height = bh;
    }
    const bctx = this.base.getContext("2d");
    if (!bctx) throw new Error("2d context unavailable");
    bctx.setTransform(dpr * m[0], 0, 0, dpr * m[3], dpr * m[4], dpr * m[5]);
    for (const target of [bctx, ctx]) {
      target.lineWidth = 2 / z;
      target.lineCap = "round";
      target.lineJoin = "round";
    }
    bctx.strokeStyle = INK;
    ctx.strokeStyle = UNSAVED;
    const unsavedPaths: Path2D[] = [];
    for (const id of visible) {
      const e = this.entries.get(id);
      if (!e) continue;
      const path = e.fitPath ?? e.path;
      if (e.unsaved) unsavedPaths.push(path);
      else if (!this.baseIds.has(id)) {
        bctx.stroke(path);
        this.baseIds.add(id);
      }
    }
    ctx.drawImage(this.base, 0, 0);
    ctx.setTransform(dpr * m[0], 0, 0, dpr * m[3], dpr * m[4], dpr * m[5]);
    for (const path of unsavedPaths) ctx.stroke(path);
  }

  /** Device pixel under a surface-relative CSS position, for tests of the DPR mapping. */
  pixelAt(sx: number, sy: number): number[] {
    const dpr = window.devicePixelRatio;
    const ctx = this.canvas.getContext("2d");
    if (!ctx) throw new Error("2d context unavailable");
    return [...ctx.getImageData(Math.round(sx * dpr), Math.round(sy * dpr), 1, 1).data];
  }

  backing(): { css: { w: number; h: number }; backing: { w: number; h: number }; dpr: number } {
    return {
      css: { w: this.canvas.clientWidth, h: this.canvas.clientHeight },
      backing: { w: this.canvas.width, h: this.canvas.height },
      dpr: window.devicePixelRatio,
    };
  }
}
