import { runCommand, type CommandName } from "./commands.js";
import { Icon } from "./Icon.js";

/**
 * One navigation standard for both canvases (whiteboard and knowledge graph), so people
 * learn it once:
 * - the wheel zooms at the pointer (owner preference 2026-11-05: no wheel scrolling), and so
 *   do trackpad swipes and pinch (pinch arrives as Ctrl + wheel);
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
 * Zoom factor for one wheel event under the shared standard: the wheel always zooms. One mouse
 * notch (about 100 px) zooms by about a third; small trackpad and pinch deltas zoom smoothly.
 */
export function wheelZoomFactor(e: { deltaY: number; deltaMode: number }): number {
  const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
  const dy = e.deltaY * unit;
  return Math.exp(-Math.max(-30, Math.min(30, dy)) / 100);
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
