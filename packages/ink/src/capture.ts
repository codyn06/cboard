import type { InkPoint, PointerKind } from "./types.js";

/**
 * Which Pointer Events extensions this browser offers (API availability only). The fallback
 * is explicit: without coalescing only the dispatched event's own point is recorded, and
 * without prediction nothing is drawn ahead of the pen. Availability says nothing about
 * whether the hardware reports anything useful through them.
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

/** `interrupted`: the recorder hit its point budget and ended the stroke itself. */
export type PointsResult = "ok" | "interrupted" | "ignored";

/** Receives one stroke at a time from the input controller. */
export interface CaptureSink {
  /** false: capture is paused (backpressure); the gesture is swallowed, never drawn natively. */
  begin(pointer: PointerKind): boolean;
  /** Confirmed points in arrival order. */
  points(points: InkPoint[]): PointsResult;
  /** Transient prediction; replaces the previous one. Never persisted (WB-03). */
  predicted(points: InkPoint[]): void;
  end(state: "completed" | "interrupted"): void;
}

/** Maps client coordinates to stable board coordinates. */
export type ToCanvas = (clientX: number, clientY: number) => { x: number; y: number };

export type InputMode = "draw" | "navigate";

export interface CaptureDiagnostics {
  /** Confirmed samples whose timestamp preceded the previous one; kept in arrival order. */
  outOfOrder: number;
  /** Pointers swallowed while a stroke was active (palm, second finger, navigation). */
  swallowedPointers: number;
  /** Wheel and key events swallowed because the camera is frozen during a stroke. */
  frozenCameraEvents: number;
  /** Strokes refused because capture was paused by the save budget. */
  refusedStrokes: number;
}

/** Per-stroke input facts for the pen test log (shared by both prototypes). */
export interface StrokeInputStats {
  strokeId: string | null;
  pointerType: PointerKind;
  startedAt: number;
  /** pointermove events seen, and confirmed samples they carried (coalesced or own). */
  moveEvents: number;
  confirmedSamples: number;
  /** Samples that came from getCoalescedEvents (0 when the API is absent or returned none). */
  coalescedSamples: number;
  predictedSamples: number;
  /** Property presence, not hardware support (correction: availability vs variation). */
  tiltPresent: boolean;
  anglesPresent: boolean;
  /** Distinct values observed; one distinct value means "no observed variation". */
  distinctPressure: number;
  distinctTilt: number;
  /** Event timeStamps of moves, for the input-to-frame proxy. */
  moveTimeStamps: number[];
  endState: "completed" | "interrupted" | "refused";
}

/** A pointer still down when ink hands a gesture over (one touch becoming a pinch). */
export interface HandoverPointer {
  pointerId: number;
  pointerType: string;
  clientX: number;
  clientY: number;
}

export interface InputControllerOptions {
  /** The drawing surface: pointerdowns whose target is inside it are candidates for ink. */
  surface: HTMLElement;
  /** Receives pointer capture for owned strokes. Defaults to `surface`. */
  captureTarget?: HTMLElement;
  toCanvas: ToCanvas;
  sink: CaptureSink;
  mode?: InputMode;
  /** Targets that keep their own behaviour: toolbars, buttons, active text editors. */
  ignore?: string;
  /**
   * Called when a touch ink stroke is interrupted by a second touch (draw mode), so the app
   * can start a pinch with both pointers; their later events then pass through. Without it,
   * the rest of that gesture is swallowed (it never draws natively).
   */
  handover?: (pointers: readonly HandoverPointer[]) => void;
  onStroke?: (stats: StrokeInputStats) => void;
  capabilities?: CaptureCapabilities;
  /** Window to listen on (capture phase, ahead of the framework's own listeners). */
  view?: Window;
}

const POINTER_KINDS: readonly string[] = ["pen", "touch", "mouse"];
const DEFAULT_IGNORE =
  "button, input, select, textarea, [contenteditable=''], [contenteditable='true'], [role='toolbar'], [data-ink-ignore]";

interface Active {
  pointerId: number;
  pointerType: string;
  start: number;
  lastT: number;
  last: { clientX: number; clientY: number } | null;
  stats: StrokeInputStats;
  pressures: Set<number>;
  tilts: Set<string>;
}

/**
 * Explicit input ownership (correction 4/3). Listens on the window in the capture phase, so
 * an owned pointer is claimed on its first pointerdown, before any framework listener sees
 * it, without toggling overlay CSS. Rules:
 *  - a pen on the surface always inks, in every mode; touch and mouse ink only in draw mode;
 *  - targets matching `ignore` (toolbars, editors) keep their behaviour;
 *  - while a stroke is active the camera is frozen: other pointers, wheel and keys are
 *    swallowed, so the transform cannot change mid-stroke;
 *  - a second touch during a touch stroke interrupts it (points kept) and hands both
 *    pointers to `handover` for a pinch;
 *  - pointerup records its own final sample when it differs from the last confirmed one,
 *    then seals; pointercancel and an unexpected lostpointercapture seal `interrupted`; a
 *    lostpointercapture after pointerup is a no-op.
 */
export class InputController {
  readonly diagnostics: CaptureDiagnostics = {
    outOfOrder: 0,
    swallowedPointers: 0,
    frozenCameraEvents: 0,
    refusedStrokes: 0,
  };
  readonly capabilities: CaptureCapabilities;
  mode: InputMode;
  private active: Active | null = null;
  /** Pointers whose whole gesture is swallowed (palm, refused stroke, unhandled pinch). */
  private readonly swallowed = new Set<number>();
  /** Pointers handed to the app after a touch stroke turned into a pinch. */
  private readonly handedOver = new Set<number>();
  private readonly touches = new Map<number, HandoverPointer>();
  private readonly target: HTMLElement;
  private readonly ignore: string;
  private readonly view: Window;

  constructor(private readonly options: InputControllerOptions) {
    this.capabilities = options.capabilities ?? detectCapabilities();
    this.mode = options.mode ?? "draw";
    this.target = options.captureTarget ?? options.surface;
    this.ignore = options.ignore ?? DEFAULT_IGNORE;
    this.view = options.view ?? window;
  }

  /** True while a stroke is being captured (the camera is frozen). */
  get inking(): boolean {
    return this.active !== null;
  }

  attach(): () => void {
    // Established before any gesture starts (correction 4): the browser never pans or
    // zooms the page from the surface, in either mode.
    this.options.surface.style.touchAction = "none";
    const w = this.view;
    const opts = { capture: true, passive: false } as const;
    w.addEventListener("pointerdown", this.onDown, opts);
    w.addEventListener("pointermove", this.onMove, opts);
    w.addEventListener("pointerup", this.onUp, opts);
    w.addEventListener("pointercancel", this.onCancel, opts);
    w.addEventListener("wheel", this.onFrozen, opts);
    w.addEventListener("keydown", this.onFrozen, opts);
    w.addEventListener("gesturestart", this.onFrozen, opts);
    this.target.addEventListener("lostpointercapture", this.onLost);
    return () => {
      w.removeEventListener("pointerdown", this.onDown, opts);
      w.removeEventListener("pointermove", this.onMove, opts);
      w.removeEventListener("pointerup", this.onUp, opts);
      w.removeEventListener("pointercancel", this.onCancel, opts);
      w.removeEventListener("wheel", this.onFrozen, opts);
      w.removeEventListener("keydown", this.onFrozen, opts);
      w.removeEventListener("gesturestart", this.onFrozen, opts);
      this.target.removeEventListener("lostpointercapture", this.onLost);
    };
  }

  private onSurface(e: Event): boolean {
    const t = e.target;
    if (!(t instanceof Element)) return false;
    return this.options.surface.contains(t) && t.closest(this.ignore) === null;
  }

  private static stop(e: Event): void {
    e.stopImmediatePropagation();
    if (e.cancelable) e.preventDefault();
  }

  private readonly onDown = (e: PointerEvent): void => {
    if (e.pointerType === "touch") {
      this.touches.set(e.pointerId, {
        pointerId: e.pointerId,
        pointerType: e.pointerType,
        clientX: e.clientX,
        clientY: e.clientY,
      });
    }
    if (this.handedOver.has(e.pointerId)) return;
    const active = this.active;
    if (active) {
      if (e.pointerId === active.pointerId) return;
      if (active.pointerType === "touch" && e.pointerType === "touch" && this.onSurface(e)) {
        this.toPinch(e);
        return;
      }
      // Pen (or another pointer) is inking: palm or navigation attempt. Camera stays frozen.
      this.diagnostics.swallowedPointers++;
      this.swallowed.add(e.pointerId);
      InputController.stop(e);
      return;
    }
    if (!POINTER_KINDS.includes(e.pointerType) || !this.onSurface(e)) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    const owns = e.pointerType === "pen" || this.mode === "draw";
    if (!owns) return;
    InputController.stop(e);
    if (!this.options.sink.begin(e.pointerType as PointerKind)) {
      this.diagnostics.refusedStrokes++;
      this.swallowed.add(e.pointerId);
      this.options.onStroke?.(this.newStats(e, "refused"));
      return;
    }
    // Synthetic events (fixture replay) have no active pointer to capture; real ones do.
    if (e.isTrusted) this.target.setPointerCapture(e.pointerId);
    this.active = {
      pointerId: e.pointerId,
      pointerType: e.pointerType,
      start: e.timeStamp,
      lastT: 0,
      last: null,
      stats: this.newStats(e, "completed"),
      pressures: new Set(),
      tilts: new Set(),
    };
    this.confirm([e], false);
  };

  private readonly onMove = (e: PointerEvent): void => {
    const touch = this.touches.get(e.pointerId);
    if (touch) {
      touch.clientX = e.clientX;
      touch.clientY = e.clientY;
    }
    if (this.swallowed.has(e.pointerId)) {
      InputController.stop(e);
      return;
    }
    const active = this.active;
    if (!active || e.pointerId !== active.pointerId) return;
    InputController.stop(e);
    active.stats.moveEvents++;
    active.stats.moveTimeStamps.push(e.timeStamp);
    const coalesced = this.capabilities.coalesced ? e.getCoalescedEvents() : [];
    if (!this.confirm(coalesced.length > 0 ? coalesced : [e], coalesced.length > 0)) return;
    const predicted = this.capabilities.predicted ? e.getPredictedEvents() : [];
    active.stats.predictedSamples += predicted.length;
    this.options.sink.predicted(predicted.map((s) => this.point(s)));
  };

  private readonly onUp = (e: PointerEvent): void => {
    this.touches.delete(e.pointerId);
    if (this.release(e)) return;
    const active = this.active;
    if (!active || e.pointerId !== active.pointerId) return;
    InputController.stop(e);
    // The up event carries the pen's final position; keep it if it moved (correction 4).
    const coalesced = this.capabilities.coalesced ? e.getCoalescedEvents() : [];
    const finals = (coalesced.length > 0 ? coalesced : [e]).filter(
      (s) => !active.last || s.clientX !== active.last.clientX || s.clientY !== active.last.clientY,
    );
    if (finals.length > 0 && !this.confirm(finals, coalesced.length > 0)) return;
    this.finish("completed", e);
  };

  private readonly onCancel = (e: PointerEvent): void => {
    this.touches.delete(e.pointerId);
    if (this.release(e)) return;
    const active = this.active;
    if (!active || e.pointerId !== active.pointerId) return;
    InputController.stop(e);
    this.finish("interrupted", e);
  };

  /** Unexpected capture loss (element removed, capture stolen): keep what was drawn. */
  private readonly onLost = (e: PointerEvent): void => {
    const active = this.active;
    if (!active || e.pointerId !== active.pointerId) return;
    this.finish("interrupted", e);
  };

  private readonly onFrozen = (e: Event): void => {
    if (!this.active) return;
    this.diagnostics.frozenCameraEvents++;
    InputController.stop(e);
  };

  /** Ends swallowing or handover for a lifted pointer; true if the event was not ours. */
  private release(e: PointerEvent): boolean {
    if (this.swallowed.delete(e.pointerId)) {
      InputController.stop(e);
      return true;
    }
    if (this.handedOver.delete(e.pointerId)) return true;
    return false;
  }

  /** One touch inking, a second touch lands: interrupt the stroke, then pinch (or swallow). */
  private toPinch(e: PointerEvent): void {
    const active = this.active;
    if (!active) return;
    InputController.stop(e);
    this.finish("interrupted", e);
    const pointers = [active.pointerId, e.pointerId]
      .map((id) => this.touches.get(id))
      .filter((p): p is HandoverPointer => p !== undefined);
    if (this.options.handover) {
      for (const p of pointers) this.handedOver.add(p.pointerId);
      this.options.handover(pointers);
    } else {
      for (const p of pointers) this.swallowed.add(p.pointerId);
    }
  }

  /** Sends confirmed samples to the sink; false if the sink interrupted the stroke. */
  private confirm(samples: readonly PointerEvent[], fromCoalesced: boolean): boolean {
    const active = this.active;
    if (!active) return false;
    const points = samples.map((s) => this.point(s, true));
    active.stats.confirmedSamples += points.length;
    if (fromCoalesced) active.stats.coalescedSamples += points.length;
    const last = samples.at(-1);
    if (last) active.last = { clientX: last.clientX, clientY: last.clientY };
    const result = this.options.sink.points(points);
    if (result !== "interrupted") return true;
    // The recorder ended the stroke (save budget): the rest of this gesture is swallowed.
    this.swallowed.add(active.pointerId);
    this.report(active, "interrupted");
    this.active = null;
    this.options.sink.predicted([]);
    return false;
  }

  private finish(state: "completed" | "interrupted", e: Event): void {
    const active = this.active;
    if (!active) return;
    this.active = null;
    if (e instanceof PointerEvent && e.isTrusted && this.target.hasPointerCapture(e.pointerId)) {
      this.target.releasePointerCapture(e.pointerId);
    }
    this.options.sink.predicted([]);
    this.options.sink.end(state);
    this.report(active, state);
  }

  private report(active: Active, state: "completed" | "interrupted"): void {
    active.stats.endState = state;
    active.stats.distinctPressure = active.pressures.size;
    active.stats.distinctTilt = active.tilts.size;
    this.options.onStroke?.(active.stats);
  }

  private newStats(e: PointerEvent, endState: StrokeInputStats["endState"]): StrokeInputStats {
    return {
      strokeId: null,
      pointerType: e.pointerType as PointerKind,
      startedAt: e.timeStamp,
      moveEvents: 0,
      confirmedSamples: 0,
      coalescedSamples: 0,
      predictedSamples: 0,
      tiltPresent: typeof e.tiltX === "number",
      anglesPresent: typeof e.altitudeAngle === "number",
      distinctPressure: 0,
      distinctTilt: 0,
      moveTimeStamps: [],
      endState,
    };
  }

  /** Raw values exactly as reported (Q6); angles only for pens, which actually measure them. */
  private point(e: PointerEvent, confirmed = false): InkPoint {
    const active = this.active;
    if (!active) throw new Error("no active stroke");
    const { x, y } = this.options.toCanvas(e.clientX, e.clientY);
    const t = e.timeStamp - active.start;
    if (confirmed) {
      if (t < active.lastT) this.diagnostics.outOfOrder++;
      else active.lastT = t;
      active.pressures.add(e.pressure);
      active.tilts.add(`${String(e.tiltX)},${String(e.tiltY)}`);
    }
    const point: InkPoint = { x, y, t, pressure: e.pressure };
    if (active.pointerType === "pen") {
      point.tilt_x = e.tiltX;
      point.tilt_y = e.tiltY;
      if (typeof e.altitudeAngle === "number") point.altitude = e.altitudeAngle;
      if (typeof e.azimuthAngle === "number") point.azimuth = e.azimuthAngle;
    }
    return point;
  }
}
