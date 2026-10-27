export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export const intersects = (a: Rect, b: Rect): boolean =>
  a.x <= b.x + b.w && b.x <= a.x + a.w && a.y <= b.y + b.h && b.y <= a.y + a.h;

export const contains = (r: Rect, x: number, y: number): boolean =>
  x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h;

/** Distance from point (px, py) to the segment a-b. */
export function segmentDistance(
  px: number,
  py: number,
  ax: number,
  ay: number,
  bx: number,
  by: number,
): number {
  const dx = bx - ax;
  const dy = by - ay;
  const len2 = dx * dx + dy * dy;
  const u = len2 === 0 ? 0 : Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / len2));
  return Math.hypot(px - (ax + u * dx), py - (ay + u * dy));
}

/** Items covering more cells than this are kept aside and always offered as candidates. */
const MAX_CELLS = 2048;

/**
 * Uniform-grid spatial index over board-space rectangles. `query` returns candidates whose
 * rectangle intersects the query rectangle; callers then run their exact geometry check
 * (segment distance, point in box), so the grid is only ever a culling and candidate filter.
 */
export class SpatialGrid {
  private readonly cells = new Map<number, Set<string>>();
  private readonly items = new Map<string, { rect: Rect; keys: number[] | null }>();
  private readonly oversized = new Set<string>();

  constructor(private readonly cell = 256) {}

  get size(): number {
    return this.items.size;
  }

  rect(id: string): Rect | null {
    return this.items.get(id)?.rect ?? null;
  }

  set(id: string, rect: Rect): void {
    this.remove(id);
    const x0 = Math.floor(rect.x / this.cell);
    const x1 = Math.floor((rect.x + rect.w) / this.cell);
    const y0 = Math.floor(rect.y / this.cell);
    const y1 = Math.floor((rect.y + rect.h) / this.cell);
    if ((x1 - x0 + 1) * (y1 - y0 + 1) > MAX_CELLS) {
      this.oversized.add(id);
      this.items.set(id, { rect, keys: null });
      return;
    }
    const keys: number[] = [];
    for (let cx = x0; cx <= x1; cx++) {
      for (let cy = y0; cy <= y1; cy++) {
        const key = cx * 100_003 + cy;
        keys.push(key);
        let bucket = this.cells.get(key);
        if (!bucket) {
          bucket = new Set();
          this.cells.set(key, bucket);
        }
        bucket.add(id);
      }
    }
    this.items.set(id, { rect, keys });
  }

  remove(id: string): void {
    const item = this.items.get(id);
    if (!item) return;
    this.items.delete(id);
    this.oversized.delete(id);
    for (const key of item.keys ?? []) {
      const bucket = this.cells.get(key);
      bucket?.delete(id);
      if (bucket?.size === 0) this.cells.delete(key);
    }
  }

  query(area: Rect): Set<string> {
    const found = new Set<string>();
    const x0 = Math.floor(area.x / this.cell);
    const x1 = Math.floor((area.x + area.w) / this.cell);
    const y0 = Math.floor(area.y / this.cell);
    const y1 = Math.floor((area.y + area.h) / this.cell);
    const consider = (id: string) => {
      const item = this.items.get(id);
      if (item && intersects(item.rect, area)) found.add(id);
    };
    if ((x1 - x0 + 1) * (y1 - y0 + 1) > this.cells.size) {
      // A query larger than the populated grid: scan the items instead.
      for (const id of this.items.keys()) consider(id);
      return found;
    }
    for (let cx = x0; cx <= x1; cx++) {
      for (let cy = y0; cy <= y1; cy++) {
        for (const id of this.cells.get(cx * 100_003 + cy) ?? []) consider(id);
      }
    }
    for (const id of this.oversized) consider(id);
    return found;
  }
}
