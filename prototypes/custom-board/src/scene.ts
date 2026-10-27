import type { CanonicalRef } from "@cboard/contracts";
import { SpatialGrid, contains, segmentDistance, type Rect } from "./grid.js";

export type Box = Rect;

interface NodeBase {
  readonly id: string;
  locked: boolean;
  /** Containing frame id, or null. Only cards and text have a parent. */
  parent: string | null;
}

export interface FrameNode extends NodeBase {
  readonly kind: "frame";
  box: Box;
  name: string;
}

/** A view of a canonical object: the ref is the only canonical content it holds (WB-10). */
export interface CardNode extends NodeBase {
  readonly kind: "card";
  box: Box;
  readonly ref: CanonicalRef;
}

export interface TextNode extends NodeBase {
  readonly kind: "text";
  box: Box;
  text: string;
}

/** Visual only (WB-09): endpoints are card ids; there is no relationship or evidence field. */
export interface ConnectorNode extends NodeBase {
  readonly kind: "connector";
  readonly from: string;
  readonly to: string;
}

export type SceneNode = FrameNode | CardNode | TextNode | ConnectorNode;
export type BoxNode = FrameNode | CardNode | TextNode;

export interface Line {
  ax: number;
  ay: number;
  bx: number;
  by: number;
}

export interface PlacedState {
  box: Box;
  parent: string | null;
}
export type Snapshot = ReadonlyMap<string, PlacedState>;

export interface MovePlan {
  /** Selected nodes plus the children of selected frames, each exactly once. */
  ids: ReadonlySet<string>;
  /** First node (or ink id) that refuses the move; the whole move is then refused. */
  blockedBy: string | null;
}

/** Height of a frame title bar, which is part of the frame hit area. */
export const FRAME_BAR = 28;

export function estimateTextBox(text: string): { w: number; h: number } {
  const lines = text.split("\n");
  const longest = Math.max(1, ...lines.map((l) => l.length));
  return { w: Math.max(40, longest * 9 + 12), h: lines.length * 22 + 6 };
}

const isBox = (n: SceneNode): n is BoxNode => n.kind !== "connector";
const center = (b: Box) => ({ x: b.x + b.w / 2, y: b.y + b.h / 2 });

function clip(box: Box, toward: { x: number; y: number }): { x: number; y: number } {
  const c = center(box);
  const dx = toward.x - c.x;
  const dy = toward.y - c.y;
  if (dx === 0 && dy === 0) return c;
  const t = Math.min(
    dx === 0 ? Infinity : box.w / 2 / Math.abs(dx),
    dy === 0 ? Infinity : box.h / 2 / Math.abs(dy),
  );
  return { x: c.x + dx * t, y: c.y + dy * t };
}

/**
 * Renderer-independent board model: ids, geometry, frame containment, connector bindings,
 * locks and canonical refs. DOM nodes, Path2D caches and SVG are projections of this and
 * never canonical. Ink is not in the scene: strokes live in ink-core's store and are always
 * locked (INV-2).
 */
export class Scene {
  private readonly nodes = new Map<string, SceneNode>();
  private readonly grid = new SpatialGrid(256);
  private readonly children = new Map<string, Set<string>>();
  private readonly links = new Map<string, Set<string>>();
  private readonly revs = new Map<string, number>();
  private readonly seq = new Map<string, number>();
  private readonly listeners = new Set<() => void>();
  private nextSeq = 0;
  private batching = 0;
  private pending = false;
  private order: string[] | null = null;
  private orderIndex: Map<string, number> | null = null;
  /** Bumped by any structural or geometric change. */
  version = 0;

  get count(): number {
    return this.nodes.size;
  }

  get(id: string): SceneNode | undefined {
    return this.nodes.get(id);
  }

  ids(): IterableIterator<string> {
    return this.nodes.keys();
  }

  revOf(id: string): number {
    return this.revs.get(id) ?? 0;
  }

  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Several changes, one notification. */
  batch(fn: () => void): void {
    this.batching++;
    try {
      fn();
    } finally {
      this.batching--;
      if (this.batching === 0 && this.pending) this.notify();
    }
  }

  add(node: SceneNode): void {
    if (this.nodes.has(node.id)) throw new Error(`duplicate node ${node.id}`);
    if (node.kind === "connector") {
      const a = this.nodes.get(node.from);
      const b = this.nodes.get(node.to);
      if (a?.kind !== "card" || b?.kind !== "card" || node.from === node.to) {
        throw new Error("a connector binds two different cards");
      }
    }
    if (node.parent !== null && this.nodes.get(node.parent)?.kind !== "frame") {
      throw new Error(`parent ${node.parent} is not a frame`);
    }
    this.nodes.set(node.id, node);
    this.seq.set(node.id, this.nextSeq++);
    this.revs.set(node.id, 1);
    if (node.parent !== null) this.addChild(node.parent, node.id);
    if (node.kind === "connector") {
      this.link(node.from, node.id);
      this.link(node.to, node.id);
    }
    this.index(node.id);
    this.notify();
  }

  remove(id: string): void {
    const node = this.nodes.get(id);
    if (!node) return;
    if (node.kind === "frame" && (this.children.get(id)?.size ?? 0) > 0) {
      throw new Error("a frame with children cannot be removed");
    }
    if ((this.links.get(id)?.size ?? 0) > 0) throw new Error("remove its connectors first");
    if (node.parent !== null) this.children.get(node.parent)?.delete(id);
    if (node.kind === "connector") {
      this.links.get(node.from)?.delete(id);
      this.links.get(node.to)?.delete(id);
    }
    this.nodes.delete(id);
    this.grid.remove(id);
    this.revs.delete(id);
    this.seq.delete(id);
    this.notify();
  }

  childrenOf(frameId: string): ReadonlySet<string> {
    return this.children.get(frameId) ?? new Set();
  }

  box(id: string): Box | null {
    const n = this.nodes.get(id);
    return n && isBox(n) ? n.box : null;
  }

  /** Bounding rectangle of any node (a connector has the box of its line). */
  rect(id: string): Box | null {
    return this.grid.rect(id);
  }

  /** A connector line: card centres clipped to the card borders. */
  line(id: string): Line | null {
    const n = this.nodes.get(id);
    if (n?.kind !== "connector") return null;
    const a = this.box(n.from);
    const b = this.box(n.to);
    if (!a || !b) return null;
    const p = clip(a, center(b));
    const q = clip(b, center(a));
    return { ax: p.x, ay: p.y, bx: q.x, by: q.y };
  }

  /** The stored fields of a node: a plain copy for inspection (no projections, no caches). */
  record(id: string): unknown {
    const n = this.nodes.get(id);
    return n ? structuredClone(n) : null;
  }

  query(area: Box): Set<string> {
    return this.grid.query(area);
  }

  /** Topmost node at a board point: candidates from the grid, then exact geometry. */
  hit(x: number, y: number, tolerance: number): string | null {
    const area = { x: x - tolerance, y: y - tolerance, w: tolerance * 2, h: tolerance * 2 };
    let best: { id: string; rank: number; seq: number } | null = null;
    for (const id of this.grid.query(area)) {
      const n = this.nodes.get(id);
      if (!n) continue;
      let rank = 0;
      if (n.kind === "card" || n.kind === "text") {
        if (contains(n.box, x, y)) rank = 3;
      } else if (n.kind === "connector") {
        const l = this.line(id);
        if (l && segmentDistance(x, y, l.ax, l.ay, l.bx, l.by) <= tolerance) rank = 2;
      } else {
        const b = n.box;
        const outer = {
          x: b.x - tolerance,
          y: b.y - tolerance,
          w: b.w + 2 * tolerance,
          h: b.h + 2 * tolerance,
        };
        const inner = {
          x: b.x + tolerance,
          y: b.y + tolerance,
          w: b.w - 2 * tolerance,
          h: b.h - 2 * tolerance,
        };
        const nearEdge = contains(outer, x, y) && !(inner.w > 0 && contains(inner, x, y));
        const inBar = contains({ x: b.x, y: b.y, w: b.w, h: Math.min(FRAME_BAR, b.h) }, x, y);
        if (nearEdge || inBar) rank = 1;
      }
      if (rank === 0) continue;
      const s = this.seq.get(id) ?? 0;
      if (!best || rank > best.rank || (rank === best.rank && s > best.seq)) {
        best = { id, rank, seq: s };
      }
    }
    return best?.id ?? null;
  }

  /** Innermost (smallest) frame containing a board point. */
  frameAt(x: number, y: number): string | null {
    let best: { id: string; area: number } | null = null;
    for (const id of this.grid.query({ x, y, w: 0, h: 0 })) {
      const n = this.nodes.get(id);
      if (n?.kind !== "frame" || !contains(n.box, x, y)) continue;
      const area = n.box.w * n.box.h;
      if (!best || area < best.area) best = { id, area };
    }
    return best?.id ?? null;
  }

  /** Containment by centre point, for nodes added without an explicit parent (seeding). */
  adoptAll(): void {
    this.batch(() => {
      for (const n of this.nodes.values()) {
        if (n.kind === "card" || n.kind === "text") {
          const c = center(n.box);
          this.setParent(n.id, this.frameAt(c.x, c.y));
        }
      }
    });
  }

  setParent(id: string, parent: string | null): void {
    const n = this.nodes.get(id);
    if (!n || n.kind === "frame" || n.kind === "connector" || n.parent === parent) return;
    if (parent !== null && this.nodes.get(parent)?.kind !== "frame") return;
    if (n.parent !== null) this.children.get(n.parent)?.delete(id);
    n.parent = parent;
    if (parent !== null) this.addChild(parent, id);
    this.bump(id);
    this.notify();
  }

  /**
   * What a move of `selected` would move: each selected node and each selected frame child,
   * once. Connectors follow their cards and are not moved themselves. Ink (an id that is not
   * in the scene) and locked nodes block the whole move.
   */
  moveSet(selected: Iterable<string>): MovePlan {
    const ids = new Set<string>();
    let blockedBy: string | null = null;
    for (const id of selected) {
      const n = this.nodes.get(id);
      if (!n) {
        blockedBy ??= id;
        continue;
      }
      if (n.kind === "connector") continue;
      ids.add(id);
      if (n.kind === "frame") for (const child of this.childrenOf(id)) ids.add(child);
    }
    for (const id of ids) {
      if (this.nodes.get(id)?.locked) blockedBy ??= id;
    }
    return { ids, blockedBy };
  }

  snapshot(ids: Iterable<string>): Snapshot {
    const out = new Map<string, PlacedState>();
    for (const id of ids) {
      const n = this.nodes.get(id);
      if (n && isBox(n)) out.set(id, { box: { ...n.box }, parent: n.parent });
    }
    return out;
  }

  /** Absolute placement from a snapshot plus an offset: applying twice cannot double-move. */
  applyOffset(before: Snapshot, dx: number, dy: number): void {
    this.batch(() => {
      for (const [id, s] of before) {
        const n = this.nodes.get(id);
        if (!n || !isBox(n)) continue;
        n.box = { ...s.box, x: s.box.x + dx, y: s.box.y + dy };
        this.touch(id);
      }
    });
  }

  restore(before: Snapshot): void {
    this.batch(() => {
      for (const [id, s] of before) {
        const n = this.nodes.get(id);
        if (!n || !isBox(n)) continue;
        n.box = { ...s.box };
        this.touch(id);
        this.setParent(id, s.parent);
      }
    });
  }

  /** After a move: nodes dropped into (or out of) a frame change parent; frame-carried ones keep it. */
  reparent(ids: ReadonlySet<string>): void {
    this.batch(() => {
      for (const id of ids) {
        const n = this.nodes.get(id);
        if (n?.kind !== "card" && n?.kind !== "text") continue;
        if (n.parent !== null && ids.has(n.parent)) continue;
        const c = center(n.box);
        this.setParent(id, this.frameAt(c.x, c.y));
      }
    });
  }

  /** false when the node is locked (locked nodes refuse edits, WB-11). */
  setText(id: string, text: string): boolean {
    const n = this.nodes.get(id);
    if (n?.kind !== "text" || n.locked) return false;
    n.text = text;
    n.box = { ...n.box, ...estimateTextBox(text) };
    this.touch(id);
    return true;
  }

  setLocked(id: string, locked: boolean): void {
    const n = this.nodes.get(id);
    if (!n || n.locked === locked) return;
    n.locked = locked;
    this.bump(id);
    this.notify();
  }

  /** Reading order: by frame, then position. Connectors are not focusable. */
  readingOrder(): readonly string[] {
    if (!this.order) {
      const anchor = (n: BoxNode): Box => {
        const p = n.parent === null ? null : this.box(n.parent);
        return p ?? n.box;
      };
      const items = [...this.nodes.values()].filter(isBox).map((n) => ({ n, a: anchor(n) }));
      items.sort(
        (p, q) =>
          p.a.y - q.a.y ||
          p.a.x - q.a.x ||
          Number(q.n.kind === "frame") - Number(p.n.kind === "frame") ||
          p.n.box.y - q.n.box.y ||
          p.n.box.x - q.n.box.x ||
          p.n.id.localeCompare(q.n.id),
      );
      this.order = items.map((i) => i.n.id);
      this.orderIndex = new Map(this.order.map((id, i) => [id, i]));
    }
    return this.order;
  }

  orderOf(id: string): number {
    this.readingOrder();
    return this.orderIndex?.get(id) ?? -1;
  }

  private addChild(frame: string, id: string): void {
    let set = this.children.get(frame);
    if (!set) {
      set = new Set();
      this.children.set(frame, set);
    }
    set.add(id);
  }

  private link(card: string, connector: string): void {
    let set = this.links.get(card);
    if (!set) {
      set = new Set();
      this.links.set(card, set);
    }
    set.add(connector);
  }

  private index(id: string): void {
    const n = this.nodes.get(id);
    if (!n) return;
    if (isBox(n)) {
      this.grid.set(id, n.box);
      return;
    }
    const l = this.line(id);
    if (l) {
      this.grid.set(id, {
        x: Math.min(l.ax, l.bx),
        y: Math.min(l.ay, l.by),
        w: Math.abs(l.bx - l.ax),
        h: Math.abs(l.by - l.ay),
      });
    }
  }

  private bump(id: string): void {
    this.revs.set(id, (this.revs.get(id) ?? 0) + 1);
  }

  /** Geometry or content changed: reindex, bump, and carry bound connectors along. */
  private touch(id: string): void {
    this.bump(id);
    this.index(id);
    for (const c of this.links.get(id) ?? []) {
      this.bump(c);
      this.index(c);
    }
    this.notify();
  }

  private notify(): void {
    this.version++;
    this.order = null;
    this.orderIndex = null;
    if (this.batching > 0) {
      this.pending = true;
      return;
    }
    this.pending = false;
    for (const l of this.listeners) l();
  }
}
