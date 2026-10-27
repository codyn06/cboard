import type { HandoverPointer } from "@cboard/ink-core";
import { viewportCoordsToSceneCoords } from "@excalidraw/excalidraw";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";

const MIN_ZOOM = 0.1;
const MAX_ZOOM = 30;

/**
 * Touch pinch/pan after ink-core hands a gesture over (a touch stroke met a second touch).
 * Excalidraw never saw those pointerdowns, so this drives its scroll and zoom directly. Two
 * fingers pinch; when one lifts, the remaining finger pans from the current camera without a
 * jump and never inks. The camera is re-anchored every time the pointer set changes.
 */
export class PinchPan {
  private readonly points = new Map<number, { x: number; y: number }>();
  private anchor: { sceneX: number; sceneY: number; dist: number; zoom: number } | null = null;
  private listening = false;

  constructor(
    private readonly api: ExcalidrawImperativeAPI,
    private readonly view: Window = window,
  ) {}

  start(pointers: readonly HandoverPointer[]): void {
    for (const p of pointers) this.points.set(p.pointerId, { x: p.clientX, y: p.clientY });
    this.reanchor();
    this.listen(true);
  }

  private readonly onMove = (e: PointerEvent): void => {
    if (!this.points.has(e.pointerId)) return;
    this.points.set(e.pointerId, { x: e.clientX, y: e.clientY });
    this.apply();
  };

  private readonly onEnd = (e: PointerEvent): void => {
    if (!this.points.delete(e.pointerId)) return;
    if (this.points.size === 0) {
      this.anchor = null;
      this.listen(false);
    } else {
      this.reanchor();
    }
  };

  private listen(on: boolean): void {
    if (on === this.listening) return;
    this.listening = on;
    for (const [type, fn] of [
      ["pointermove", this.onMove],
      ["pointerup", this.onEnd],
      ["pointercancel", this.onEnd],
    ] as const) {
      if (on) this.view.addEventListener(type, fn, true);
      else this.view.removeEventListener(type, fn, true);
    }
  }

  private measure(): { x: number; y: number; dist: number } {
    const pts = [...this.points.values()];
    const x = pts.reduce((s, p) => s + p.x, 0) / pts.length;
    const y = pts.reduce((s, p) => s + p.y, 0) / pts.length;
    const [a, b] = pts;
    return { x, y, dist: a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0 };
  }

  private reanchor(): void {
    if (this.points.size === 0) return;
    const c = this.measure();
    const state = this.api.getAppState();
    const scene = viewportCoordsToSceneCoords({ clientX: c.x, clientY: c.y }, state);
    this.anchor = { sceneX: scene.x, sceneY: scene.y, dist: c.dist, zoom: state.zoom.value };
  }

  private apply(): void {
    const anchor = this.anchor;
    if (!anchor || this.points.size === 0) return;
    const c = this.measure();
    const state = this.api.getAppState();
    const zoom =
      anchor.dist > 0 && c.dist > 0
        ? Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, (anchor.zoom * c.dist) / anchor.dist))
        : anchor.zoom;
    this.api.updateScene({
      appState: {
        scrollX: (c.x - state.offsetLeft) / zoom - anchor.sceneX,
        scrollY: (c.y - state.offsetTop) / zoom - anchor.sceneY,
        zoom: { value: zoom as typeof state.zoom.value },
      },
    });
  }
}
