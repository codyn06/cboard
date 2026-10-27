import { IdbChunkStore, InkSession, type InkPrototypeHook } from "@cboard/ink-core";
import {
  Excalidraw,
  sceneCoordsToViewportCoords,
  viewportCoordsToSceneCoords,
} from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { ExcalidrawInkAdapter } from "./adapter.js";
import "./styles.css";

// Fonts come from Excalidraw's dist, served at "/" by vite.config.ts (no CDN fetches).
window.EXCALIDRAW_ASSET_PATH = "/";

interface Started {
  hook: InkPrototypeHook;
  adapter: ExcalidrawInkAdapter;
}

const message = (error: unknown): string =>
  error instanceof Error ? `${error.name}: ${error.message}` : String(error);

function App() {
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [started, setStarted] = useState<Started | null>(null);
  const [status, setStatus] = useState("starting");
  const [toolsMode, setToolsMode] = useState(false);
  const capture = useRef<HTMLDivElement>(null);
  const overlay = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const captureElement = capture.current;
    const overlayCanvas = overlay.current;
    if (!api || !captureElement || !overlayCanvas) return;
    let cancelled = false;
    let detach: (() => void) | null = null;
    const boot = async () => {
      // ink-core's IndexedDB store is the only source of original ink; the Excalidraw scene
      // starts empty and is rebuilt from it (Excalidraw itself persists nothing here).
      const store = await IdbChunkStore.open();
      const adapter = new ExcalidrawInkAdapter(api);
      const session = new InkSession({
        store,
        captureElement,
        overlayCanvas,
        adapter,
        // Stable scene coordinates: Excalidraw's own scroll/zoom/offset transform. The
        // capture element and Excalidraw's container share the same top-left (both fill
        // the viewport), so offsetLeft/offsetTop equal the capture element's origin.
        toCanvas: (clientX, clientY) =>
          viewportCoordsToSceneCoords({ clientX, clientY }, api.getAppState()),
        toScreen: (x, y) => {
          const state = api.getAppState();
          const v = sceneCoordsToViewportCoords({ sceneX: x, sceneY: y }, state);
          return { x: v.x - state.offsetLeft, y: v.y - state.offsetTop };
        },
      });
      const stop = await session.start();
      if (cancelled) {
        stop();
        store.close();
        return;
      }
      detach = stop;
      const hook = session.hook();
      window.__ink = hook;
      setStarted({ hook, adapter });
      const caps = hook.capabilities;
      setStatus(
        `coalesced: ${caps.coalesced ? "supported" : "fallback (event point only)"} · ` +
          `predicted: ${caps.predicted ? "supported" : "fallback (none drawn)"} · ` +
          `recovered: ${String(hook.recovered.length)}`,
      );
    };
    boot().catch((error: unknown) => {
      console.error(error);
      setStatus(`start failed: ${message(error)}`);
    });
    return () => {
      cancelled = true;
      detach?.();
    };
  }, [api]);

  const run = (label: string, action: (hook: InkPrototypeHook, id: string) => Promise<string>) => {
    const id = started?.adapter.latest;
    if (!started || !id) {
      setStatus(`${label}: no stroke yet`);
      return;
    }
    action(started.hook, id).then(
      (result) => {
        setStatus(`${label}: ${result}`);
      },
      (error: unknown) => {
        setStatus(`${label} failed: ${message(error)}`);
      },
    );
  };

  return (
    <>
      <div className="board">
        <Excalidraw excalidrawAPI={setApi} />
      </div>
      <div
        ref={capture}
        className="capture"
        style={{ pointerEvents: toolsMode ? "none" : "auto" }}
        aria-label="Ink capture surface"
      />
      <canvas ref={overlay} className="overlay" aria-hidden="true" />
      <div className="controls" role="toolbar" aria-label="Ink controls">
        <button
          type="button"
          onClick={() => {
            run(
              "recognize",
              async (h, id) => `rectangle score ${(await h.recognize(id)).toFixed(3)}`,
            );
          }}
        >
          Recognize
        </button>
        <button
          type="button"
          onClick={() => {
            run("clean up", (h, id) => h.applyCleanup(id).then(() => "fitted rectangle shown"));
          }}
        >
          Clean up (fit rectangle)
        </button>
        <button
          type="button"
          onClick={() => {
            run("show original", (h, id) => h.showOriginal(id).then(() => "original shown"));
          }}
        >
          Show original
        </button>
        <button
          type="button"
          onClick={() => {
            run("undo", (h) => h.undo().then(() => "done"));
          }}
        >
          Undo
        </button>
        <label>
          <input
            type="checkbox"
            checked={toolsMode}
            onChange={(e) => {
              setToolsMode(e.target.checked);
            }}
          />
          Excalidraw tools (pan/zoom; ink capture off)
        </label>
        <output className="status">{status}</output>
      </div>
    </>
  );
}

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
createRoot(root).render(<App />);
