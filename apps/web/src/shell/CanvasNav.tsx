import { runCommand, type CommandName } from "./commands.js";
import { Icon } from "./Icon.js";

/**
 * One navigation standard for both canvases (whiteboard and knowledge graph), so people
 * learn it once:
 * - the mouse wheel zooms at the pointer (owner preference 2026-11-05: no wheel scrolling),
 *   and so does a trackpad pinch (it arrives as Ctrl + wheel); a trackpad two-finger swipe
 *   pans in any direction (owner decision 2026-11-14, #187; see classifyWheel);
 * - the view moves by dragging with the middle (wheel) button on both; also empty space on
 *   the graph, Space + drag or the hand tool on the whiteboard, two fingers on touch screens;
 * - Ctrl/Cmd + = and - zoom, Ctrl/Cmd + 0 resets to 100 %, Shift + 1 fits everything;
 * - the same control, "−  100 %  +  Fit", at the right end of each canvas's bar.
 * The open canvas registers the zoom commands (shell/commands.ts).
 */
export function CanvasNav({ zoom }: { zoom: number | null }) {
  const percent = zoom === null ? "–" : `${String(Math.round(zoom * 100))}%`;
  return (
    <span className="canvas-nav" role="group" aria-label="Zoom">
      <button
        type="button"
        aria-label="Zoom out"
        title="Zoom out (Ctrl −)"
        onClick={() => {
          runCommand("zoom-out");
        }}
      >
        −
      </button>
      <button
        type="button"
        className="canvas-nav-level"
        aria-label={`Zoom ${percent}, reset to 100%`}
        title="Reset to 100% (Ctrl 0)"
        onClick={() => {
          runCommand("zoom-reset");
        }}
      >
        {percent}
      </button>
      <button
        type="button"
        aria-label="Zoom in"
        title="Zoom in (Ctrl +)"
        onClick={() => {
          runCommand("zoom-in");
        }}
      >
        +
      </button>
      <button
        type="button"
        className="canvas-nav-fit"
        title="Fit everything (Shift 1)"
        onClick={() => {
          runCommand("fit");
        }}
      >
        <Icon name="fit" size={16} />
        <span className="canvas-nav-fit-label">Fit</span>
      </button>
    </span>
  );
}

/**
 * Zoom factor for one wheel event: one mouse notch (about 100 px) zooms by about a third;
 * small trackpad pinch deltas zoom smoothly.
 */
export function wheelZoomFactor(e: { deltaY: number; deltaMode: number }): number {
  const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
  const dy = e.deltaY * unit;
  return Math.exp(-Math.max(-30, Math.min(30, dy)) / 100);
}

export type WheelIntent = "zoom" | "pan";
export type WheelGesture = { intent: WheelIntent; at: number };
export const WHEEL_QUIET_MS = 150;
/** Smallest whole-pixel vertical step treated as a mouse notch (zoom); smaller steps pan. */
export const WHEEL_NOTCH_MIN = 50;

type WheelLike = {
  deltaX: number;
  deltaY: number;
  deltaMode: number;
  ctrlKey: boolean;
  metaKey: boolean;
};

/**
 * Decides whether one wheel event zooms or pans. Browsers do not say which device produced it,
 * so this is a heuristic: Ctrl/Cmd (pinch) or line/page units (mouse) zoom; pixel deltas with a
 * horizontal part, a fractional step or a small step (trackpad) pan; large whole-number steps
 * with no horizontal part (mouse notch, about 100 px in Chromium and Firefox on Windows) zoom.
 * The first event of a gesture decides, and the choice holds until WHEEL_QUIET_MS pass without
 * events, so a swipe never flips to zoom midway. `gesture` is mutated.
 * shortcut: small accelerated mouse steps (some macOS mice) pan; add a user preference if reported.
 */
export function classifyWheel(e: WheelLike, gesture: WheelGesture, now: number): WheelIntent {
  const quiet = now - gesture.at >= WHEEL_QUIET_MS;
  gesture.at = now;
  if (e.ctrlKey || e.metaKey) return "zoom";
  if (e.deltaMode !== 0) {
    gesture.intent = "zoom";
    return "zoom";
  }
  if (quiet)
    gesture.intent =
      e.deltaX !== 0 || !Number.isInteger(e.deltaY) || Math.abs(e.deltaY) < WHEEL_NOTCH_MIN
        ? "pan"
        : "zoom";
  return gesture.intent;
}

type WheelStep = { panX: number; panY: number; zoom: number; x: number; y: number };

/**
 * Collects wheel events and applies them once per animation frame (smooth zoom, one scene
 * update per frame). `apply` gets the summed pan in screen pixels (pan first) and the product
 * of zoom factors about the last zooming pointer position. Attach `onWheel` with
 * { capture: true, passive: false }.
 */
export function wheelNavigator(
  accepts: (e: WheelEvent) => boolean,
  apply: (step: WheelStep) => void,
  raf: (cb: () => void) => number = (cb) => requestAnimationFrame(cb),
  cancel: (id: number) => void = (id) => {
    cancelAnimationFrame(id);
  },
) {
  const gesture: WheelGesture = { intent: "zoom", at: -Infinity };
  let pending: WheelStep | null = null;
  let frame = 0;
  const flush = () => {
    frame = 0;
    const step = pending;
    pending = null;
    if (step) apply(step);
  };
  return {
    onWheel: (e: WheelEvent) => {
      if (!accepts(e)) return;
      e.preventDefault();
      e.stopPropagation();
      pending ??= { panX: 0, panY: 0, zoom: 1, x: e.clientX, y: e.clientY };
      if (classifyWheel(e, gesture, e.timeStamp) === "pan") {
        pending.panX += e.deltaX;
        pending.panY += e.deltaY;
      } else {
        pending.zoom *= wheelZoomFactor(e);
        pending.x = e.clientX;
        pending.y = e.clientY;
      }
      frame ||= raf(flush);
    },
    dispose: () => {
      if (frame) cancel(frame);
      frame = 0;
      pending = null;
    },
  };
}

/** The standard navigation keys; returns the command a key press means, if any. */
export function canvasNavKey(e: {
  key: string;
  code: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}): CommandName | null {
  if (e.altKey) return null;
  const mod = e.ctrlKey || e.metaKey;
  if (mod && (e.key === "=" || e.key === "+")) return "zoom-in";
  if (mod && (e.key === "-" || e.key === "_")) return "zoom-out";
  if (mod && e.key === "0") return "zoom-reset";
  if (!mod && e.shiftKey && e.code === "Digit1") return "fit";
  return null;
}
