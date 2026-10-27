import type { HandoverPointer, InputMode } from "@cboard/ink-core";
import type { BoardCamera, Point } from "./camera.js";
import type { BoardController, Drag } from "./controller.js";
import type { Rect } from "./grid.js";
import type { InkLayer } from "./ink-layer.js";
import type { NodeLayers } from "./layers.js";
import type { Scene } from "./scene.js";

const HIT_PX = 6;
const DRAG_PX = 3;
const ARROW_STEP = 10;
const KEY_PAN_PX = 60;

type Gesture =
  | { kind: "pan"; id: number; lastX: number; lastY: number; moved: boolean; shift: boolean }
  | {
      kind: "drag";
      id: number;
      startBoard: Point;
      startX: number;
      startY: number;
      drag: Drag | null;
      moved: boolean;
      dx: number;
      dy: number;
    }
  | { kind: "marquee"; id: number; start: Point; rect: Rect };

export interface GestureParts {
  surface: HTMLElement;
  camera: BoardCamera;
  scene: Scene;
  ink: InkLayer;
  board: BoardController;
  layers: NodeLayers;
  mode: () => InputMode;
  edit: (id: string) => boolean;
  undo: () => void;
}

const IGNORED = "textarea, input, button, [data-ink-ignore]";

/**
 * Board gestures for input that ink does not own. Ink-core's controller listens first (window,
 * capture) and stops the events it owns, so pen, and in draw mode mouse and touch, never reach
 * this. Here: wheel zoom, two-finger pinch (also after ink hands a touch gesture over), click
 * or marquee selection, drag-move, empty-space pan, and the keyboard alternatives for each.
 */
export class Gestures {
  private gesture: Gesture | null = null;
  private readonly touches = new Map<number, Point>();
  private pinch: { board: Point; dist: number; zoom: number } | null = null;

  constructor(private readonly p: GestureParts) {
    const { surface } = p;
    surface.addEventListener("pointerdown", this.onDown);
    surface.addEventListener("wheel", this.onWheel, { passive: false });
    surface.addEventListener("dblclick", this.onDouble);
    window.addEventListener("pointermove", this.onMove);
    window.addEventListener("pointerup", this.onUp);
    window.addEventListener("pointercancel", this.onUp);
    window.addEventListener("keydown", this.onKey);
  }

  private local(e: { clientX: number; clientY: number }): Point {
    const r = this.p.surface.getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  }

  private hitAt(board: Point): string | null {
    const tol = HIT_PX / this.p.camera.zoom;
    return this.p.scene.hit(board.x, board.y, tol) ?? this.p.ink.hit(board.x, board.y, tol);
  }

  /** A touch gesture ink gave up (second finger): both fingers now pinch. */
  startPinch(pointers: readonly HandoverPointer[]): void {
    this.endGesture();
    for (const q of pointers) this.touches.set(q.pointerId, this.local(q));
    this.reanchor();
  }

  private centroid(): { c: Point; dist: number } {
    const pts = [...this.touches.values()];
    const n = Math.max(1, pts.length);
    const c = {
      x: pts.reduce((s, q) => s + q.x, 0) / n,
      y: pts.reduce((s, q) => s + q.y, 0) / n,
    };
    const [a, b] = pts;
    return { c, dist: a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0 };
  }

  private reanchor(): void {
    if (this.touches.size === 0) {
      this.pinch = null;
      return;
    }
    const { c, dist } = this.centroid();
    this.pinch = { board: this.p.camera.toBoard(c.x, c.y), dist, zoom: this.p.camera.zoom };
  }

  private applyPinch(): void {
    const a = this.pinch;
    if (!a) return;
    const { c, dist } = this.centroid();
    const zoom = a.dist > 0 && dist > 0 ? (a.zoom * dist) / a.dist : a.zoom;
    this.p.camera.anchor(a.board, c, zoom);
  }

  private readonly onDown = (e: PointerEvent): void => {
    if (e.target instanceof Element && e.target.closest(IGNORED)) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    const at = this.local(e);
    if (e.pointerType === "touch") {
      this.touches.set(e.pointerId, at);
      if (this.touches.size >= 2) {
        this.endGesture();
        this.reanchor();
        return;
      }
    }
    if (this.gesture || this.pinch) return;
    if (e.isTrusted) this.p.surface.setPointerCapture(e.pointerId);
    const board = this.p.camera.toBoard(at.x, at.y);
    const hit = this.hitAt(board);
    const { board: ctl } = this.p;
    if (hit !== null) {
      if (e.shiftKey) ctl.select([hit], "toggle");
      else if (!ctl.selection.has(hit)) ctl.select([hit]);
      this.focusHit(hit);
      this.gesture = {
        kind: "drag",
        id: e.pointerId,
        startBoard: board,
        startX: at.x,
        startY: at.y,
        drag: null,
        moved: false,
        dx: 0,
        dy: 0,
      };
    } else if (e.shiftKey) {
      this.gesture = {
        kind: "marquee",
        id: e.pointerId,
        start: board,
        rect: { x: board.x, y: board.y, w: 0, h: 0 },
      };
    } else {
      this.gesture = {
        kind: "pan",
        id: e.pointerId,
        lastX: at.x,
        lastY: at.y,
        moved: false,
        shift: e.shiftKey,
      };
    }
  };

  private focusHit(id: string): void {
    if (this.p.scene.get(id) && this.p.scene.get(id)?.kind !== "connector") {
      this.p.layers.focusNode(id, false);
    }
  }

  private readonly onMove = (e: PointerEvent): void => {
    if (this.touches.has(e.pointerId)) {
      this.touches.set(e.pointerId, this.local(e));
      if (this.pinch) {
        this.applyPinch();
        return;
      }
    }
    const g = this.gesture;
    if (!g || g.id !== e.pointerId) return;
    const at = this.local(e);
    if (g.kind === "pan") {
      if (Math.hypot(at.x - g.lastX, at.y - g.lastY) > 0) g.moved = true;
      this.p.camera.panBy(at.x - g.lastX, at.y - g.lastY);
      g.lastX = at.x;
      g.lastY = at.y;
    } else if (g.kind === "drag") {
      if (!g.moved && Math.hypot(at.x - g.startX, at.y - g.startY) < DRAG_PX) return;
      if (!g.moved) {
        g.moved = true;
        g.drag = this.p.board.beginDrag(this.p.board.selection);
      }
      const b = this.p.camera.toBoard(at.x, at.y);
      g.dx = b.x - g.startBoard.x;
      g.dy = b.y - g.startBoard.y;
      g.drag?.update(g.dx, g.dy);
    } else {
      const b = this.p.camera.toBoard(at.x, at.y);
      g.rect = {
        x: Math.min(g.start.x, b.x),
        y: Math.min(g.start.y, b.y),
        w: Math.abs(b.x - g.start.x),
        h: Math.abs(b.y - g.start.y),
      };
      this.p.layers.setMarquee(g.rect);
    }
  };

  private readonly onUp = (e: PointerEvent): void => {
    if (this.touches.delete(e.pointerId)) {
      if (this.pinch) {
        this.reanchor();
        return;
      }
    }
    const g = this.gesture;
    if (!g || g.id !== e.pointerId) return;
    this.endGesture(e.type === "pointercancel");
  };

  /** Finishes the active gesture: a drag becomes one undo step, a marquee selects. */
  private endGesture(cancelled = false): void {
    const g = this.gesture;
    this.gesture = null;
    if (!g) return;
    const { board, layers } = this.p;
    if (g.kind === "drag") {
      g.drag?.end(g.dx, g.dy);
    } else if (g.kind === "pan") {
      if (!g.moved && !cancelled && !g.shift) board.clearSelection();
    } else {
      layers.setMarquee(null);
      const ids = [...this.p.scene.query(g.rect)].filter((id) => {
        const r = this.p.scene.rect(id);
        return (
          r !== null &&
          r.x >= g.rect.x &&
          r.y >= g.rect.y &&
          r.x + r.w <= g.rect.x + g.rect.w &&
          r.y + r.h <= g.rect.y + g.rect.h
        );
      });
      board.select(ids, "add");
    }
  }

  private readonly onWheel = (e: WheelEvent): void => {
    e.preventDefault();
    const at = this.local(e);
    const rate = e.ctrlKey ? 0.01 : 0.001;
    this.p.camera.zoomAt(at.x, at.y, this.p.camera.zoom * Math.exp(-e.deltaY * rate));
  };

  private readonly onDouble = (e: MouseEvent): void => {
    if (this.p.mode() !== "navigate") return;
    const at = this.local(e);
    const b = this.p.camera.toBoard(at.x, at.y);
    const hit = this.p.scene.hit(b.x, b.y, HIT_PX / this.p.camera.zoom);
    if (hit !== null) this.p.edit(hit);
  };

  private zoomBy(factor: number): void {
    const r = this.p.surface.getBoundingClientRect();
    this.p.camera.zoomAt(r.width / 2, r.height / 2, this.p.camera.zoom * factor);
  }

  /** Keyboard alternatives: every pointer gesture has one (WB-13). */
  private readonly onKey = (e: KeyboardEvent): void => {
    const t = e.target;
    if (t instanceof Element && t.closest("textarea, input, select")) return;
    if (e.altKey) return;
    const { board, layers, scene } = this.p;
    const key = e.key;
    if ((e.ctrlKey || e.metaKey) && key.toLowerCase() === "z") {
      e.preventDefault();
      this.p.undo();
      return;
    }
    if (e.ctrlKey || e.metaKey) return;
    const focused = layers.focusedId();
    if (key === "+" || key === "=") {
      e.preventDefault();
      this.zoomBy(1.25);
    } else if (key === "-" || key === "_") {
      e.preventDefault();
      this.zoomBy(0.8);
    } else if (key === "Escape") {
      board.clearSelection();
    } else if (key === "Tab" && focused) {
      this.stepFocus(focused, e.shiftKey ? -1 : 1, e);
    } else if (key === " " && focused) {
      e.preventDefault();
      board.select([focused], "toggle");
    } else if (key === "Enter" && focused) {
      if (scene.get(focused)?.kind === "text") {
        e.preventDefault();
        this.p.edit(focused);
      }
    } else if (key.startsWith("Arrow")) {
      this.arrow(key, e, focused);
    }
  };

  private stepFocus(from: string, dir: 1 | -1, e: KeyboardEvent): void {
    const order = this.p.scene.readingOrder();
    const next = order[this.p.scene.orderOf(from) + dir];
    if (next === undefined) return;
    e.preventDefault();
    this.p.layers.focusNode(next);
  }

  private arrow(key: string, e: KeyboardEvent, focused: string | null): void {
    const { board, camera } = this.p;
    const sign = key === "ArrowRight" || key === "ArrowDown" ? 1 : -1;
    const horizontal = key === "ArrowLeft" || key === "ArrowRight";
    e.preventDefault();
    if (board.selection.size > 0) {
      const step = (e.shiftKey ? 1 : ARROW_STEP) * sign;
      board.moveBy(board.selection, horizontal ? step : 0, horizontal ? 0 : step);
    } else if (focused) {
      this.stepFocus(focused, sign, e);
    } else {
      camera.panBy(horizontal ? -sign * KEY_PAN_PX : 0, horizontal ? 0 : -sign * KEY_PAN_PX);
    }
  }
}
