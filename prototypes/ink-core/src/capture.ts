import type { InkPoint, PointerKind } from "./types.js";

/**
 * Which Pointer Events extensions this browser offers. The fallback is explicit: without
 * coalescing only the dispatched event's own point is recorded, and without prediction
 * nothing is drawn ahead of the pen.
 */
export interface CaptureCapabilities {
  coalesced: boolean;
  predicted: boolean;
}

export function detectCapabilities(): CaptureCapabilities {
  if (typeof PointerEvent === "undefined") return { coalesced: false, predicted: false };
  const proto = PointerEvent.prototype as Partial<PointerEvent>;
  return {
    coalesced: typeof proto.getCoalescedEvents === "function",
    predicted: typeof proto.getPredictedEvents === "function",
  };
}

/** Receives one stroke at a time from a capture surface. */
export interface CaptureSink {
  begin(pointer: PointerKind): void;
  /** Confirmed points in timestamp order. */
  points(points: InkPoint[]): void;
  /** Transient prediction; replaces the previous one. Never persisted (WB-03). */
  predicted(points: InkPoint[]): void;
  end(state: "completed" | "interrupted"): void;
}

/** Maps client coordinates to stable canvas (board) coordinates. */
export type ToCanvas = (clientX: number, clientY: number) => { x: number; y: number };

export interface CaptureDiagnostics {
  /** Confirmed samples whose timestamp preceded the previous one; kept in arrival order. */
  outOfOrder: number;
  /** Strokes ignored because another pointer was already drawing. */
  ignoredPointers: number;
}

const POINTER_KINDS: readonly string[] = ["pen", "touch", "mouse"];

/**
 * Framework-independent pen capture (WB-01..03). Attach it to an element layered above
 * the framework canvas; the framework only renders what the store holds.
 */
export class PointerCapture {
  readonly diagnostics: CaptureDiagnostics = { outOfOrder: 0, ignoredPointers: 0 };
  private active: { pointerId: number; start: number; lastT: number } | null = null;

  constructor(
    private readonly element: HTMLElement,
    private readonly toCanvas: ToCanvas,
    private readonly sink: CaptureSink,
    readonly capabilities: CaptureCapabilities = detectCapabilities(),
  ) {}

  attach(): () => void {
    const el = this.element;
    el.style.touchAction = "none";
    el.addEventListener("pointerdown", this.onDown);
    el.addEventListener("pointermove", this.onMove);
    el.addEventListener("pointerup", this.onUp);
    el.addEventListener("pointercancel", this.onCancel);
    return () => {
      el.removeEventListener("pointerdown", this.onDown);
      el.removeEventListener("pointermove", this.onMove);
      el.removeEventListener("pointerup", this.onUp);
      el.removeEventListener("pointercancel", this.onCancel);
    };
  }

  private readonly onDown = (e: PointerEvent): void => {
    if (!POINTER_KINDS.includes(e.pointerType)) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    if (this.active) {
      this.diagnostics.ignoredPointers++;
      return;
    }
    // Synthetic events (fixture replay) have no active pointer to capture; real ones do.
    if (e.isTrusted) this.element.setPointerCapture(e.pointerId);
    this.active = { pointerId: e.pointerId, start: e.timeStamp, lastT: 0 };
    this.sink.begin(e.pointerType as PointerKind);
    this.sink.points([this.point(e)]);
  };

  private readonly onMove = (e: PointerEvent): void => {
    const active = this.active;
    if (!active || e.pointerId !== active.pointerId) return;
    const coalesced = this.capabilities.coalesced ? e.getCoalescedEvents() : [];
    const samples = (coalesced.length > 0 ? coalesced : [e])
      .slice()
      .sort((a, b) => a.timeStamp - b.timeStamp);
    this.sink.points(samples.map((s) => this.point(s)));
    const predicted = this.capabilities.predicted ? e.getPredictedEvents() : [];
    this.sink.predicted(predicted.map((s) => this.point(s, false)));
  };

  private readonly onUp = (e: PointerEvent): void => {
    if (!this.active || e.pointerId !== this.active.pointerId) return;
    this.finish("completed");
  };

  /** Palm rejection, pan takeover or device loss: keep what was drawn, sealed interrupted. */
  private readonly onCancel = (e: PointerEvent): void => {
    if (!this.active || e.pointerId !== this.active.pointerId) return;
    this.finish("interrupted");
  };

  private finish(state: "completed" | "interrupted"): void {
    this.active = null;
    this.sink.predicted([]);
    this.sink.end(state);
  }

  /** Raw values exactly as reported (Q6); angles only for pens, which actually measure them. */
  private point(e: PointerEvent, confirmed = true): InkPoint {
    const active = this.active;
    if (!active) throw new Error("no active stroke");
    const { x, y } = this.toCanvas(e.clientX, e.clientY);
    const t = e.timeStamp - active.start;
    if (confirmed) {
      if (t < active.lastT) this.diagnostics.outOfOrder++;
      else active.lastT = t;
    }
    const point: InkPoint = { x, y, t: Math.max(t, 0), pressure: e.pressure };
    if (e.pointerType === "pen") {
      point.tilt_x = e.tiltX;
      point.tilt_y = e.tiltY;
      if (typeof e.altitudeAngle === "number") point.altitude = e.altitudeAngle;
      if (typeof e.azimuthAngle === "number") point.azimuth = e.azimuthAngle;
    }
    return point;
  }
}
