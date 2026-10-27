import {
  FAST_TEST_LIMITS,
  FaultyChunkStore,
  InkSession,
  PenTestLog,
  SaveStatusView,
  StubResolver,
  detectCapabilities,
  installTestHook,
  mountPenTestPanel,
  prototypeFlags,
  type AppTestHooks,
  type InkPrototypeHook,
} from "@cboard/ink-core";
import {
  Excalidraw,
  sceneCoordsToViewportCoords,
  viewportCoordsToSceneCoords,
} from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { ExcalidrawInkAdapter, isInk } from "./adapter.js";
import { CardLayer } from "./cards.js";
import { installExcalidrawTestHook } from "./dev-hook.js";
import { PinchPan } from "./pinch.js";
import { seedObjects } from "./seed.js";
import "./styles.css";

// Fonts come from Excalidraw's dist, served at "/" by vite.config.ts (no CDN fetches).
window.EXCALIDRAW_ASSET_PATH = "/";

const message = (error: unknown): string =>
  error instanceof Error ? `${error.name}: ${error.message}` : String(error);

// Hoisted: a new object per render makes Excalidraw's UI tunnels re-render without end.
const UI_OPTIONS = { canvasActions: { loadScene: false } } as const;

interface Started {
  hook: InkPrototypeHook;
  adapter: ExcalidrawInkAdapter;
}

function App() {
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [started, setStarted] = useState<Started | null>(null);
  const [status, setStatus] = useState("starting");
  const adapterRef = useRef<ExcalidrawInkAdapter | null>(null);
  const board = useRef<HTMLDivElement>(null);
  const overlay = useRef<HTMLCanvasElement>(null);
  const controls = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const surface = board.current;
    const overlayCanvas = overlay.current;
    const controlsEl = controls.current;
    if (!api || !surface || !overlayCanvas || !controlsEl) return;
    const flags = prototypeFlags(import.meta.env.DEV);
    const adapter = new ExcalidrawInkAdapter(api);
    adapterRef.current = adapter;
    const resolver = new StubResolver();
    const cards = new CardLayer(api, resolver);
    adapter.attachCards(cards);
    const pinch = new PinchPan(api);
    const penLog =
      flags.pentest || flags.test
        ? new PenTestLog("excalidraw", detectCapabilities(), () => session.recorder.flushes)
        : null;
    const saveView = new SaveStatusView(controlsEl, {
      retry: () => {
        session.recorder.retry();
      },
      exportUnsaved: () => session.recorder.unsaved(),
    });
    const faulty: { current: FaultyChunkStore | null } = { current: null };
    // ink-core's IndexedDB store is the only source of original ink; the Excalidraw scene
    // starts empty and is rebuilt from it (Excalidraw itself persists nothing here).
    const { session, store } = InkSession.withIdb(
      {
        surface,
        overlayCanvas,
        adapter,
        // Stable scene coordinates: Excalidraw's own scroll/zoom/offset transform.
        toCanvas: (clientX, clientY) =>
          viewportCoordsToSceneCoords({ clientX, clientY }, api.getAppState()),
        toScreen: (x, y) => {
          const state = api.getAppState();
          const v = sceneCoordsToViewportCoords({ sceneX: x, sceneY: y }, state);
          return { x: v.x - state.offsetLeft, y: v.y - state.offsetTop };
        },
        handover: (pointers) => {
          pinch.start(pointers);
        },
        ...(flags.fast ? { limits: FAST_TEST_LIMITS } : {}),
        onStatus: (s) => {
          saveView.update(s);
        },
        ...(penLog
          ? {
              onStroke: (s) => {
                penLog.stroke(s);
              },
              onInput: (t) => {
                penLog.input(t);
              },
            }
          : {}),
      },
      (inner) => {
        if (!import.meta.env.DEV || !flags.test) return inner;
        faulty.current = new FaultyChunkStore(inner);
        return faulty.current;
      },
    );
    surface.dataset["inkSurface"] = "";
    const hook = session.hook();
    // Dev builds only: capture itself works (over a pending buffer) even while storage is
    // blocked; the read/replay hook is a test surface and never ships.
    if (import.meta.env.DEV) window.__ink = hook;
    setStarted({ hook, adapter });
    const caps = hook.capabilities;
    setStatus(
      `coalesced: ${caps.coalesced ? "supported" : "fallback (event point only)"} · ` +
        `predicted: ${caps.predicted ? "supported" : "fallback (none drawn)"}`,
    );
    const unmountPen = flags.pentest && penLog ? mountPenTestPanel(document.body, penLog) : null;

    if (import.meta.env.DEV && flags.test && faulty.current && penLog) {
      const app: AppTestHooks = {
        seedObjects: (workload) => {
          seedObjects(api, cards, resolver, workload);
          return Promise.resolve();
        },
        objectCount: () =>
          api
            .getSceneElements()
            .filter(
              (e) =>
                !isInk(e.id) && e.type !== "freedraw" && !("containerId" in e && e.containerId),
            ).length,
        camera: () => {
          const s = api.getAppState();
          return { x: -s.scrollX, y: -s.scrollY, zoom: s.zoom.value };
        },
        setCamera: (c) => {
          api.updateScene({
            appState: {
              scrollX: -c.x,
              scrollY: -c.y,
              zoom: { value: c.zoom as ReturnType<typeof api.getAppState>["zoom"]["value"] },
            },
          });
        },
        addCard: (ref, at) => cards.add(ref, at),
        cardDisplay: (id) => cards.display(id),
        cardRecord: (id) => cards.record(id),
      };
      installTestHook({
        faulty: faulty.current,
        store,
        refresh: () => session.fullRefresh(),
        penLog,
        resolver,
        app,
      });
      installExcalidrawTestHook(api, adapter);
    }

    let cancelled = false;
    let detach: (() => void) | null = null;
    session
      .start(store)
      .then((stop) => {
        if (cancelled) stop();
        else detach = stop;
      })
      .catch((error: unknown) => {
        console.error(error);
        setStatus(`start failed: ${message(error)}`);
      });
    return () => {
      cancelled = true;
      detach?.();
      unmountPen?.();
      saveView.element.remove();
      store.close();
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
      <div className="board" ref={board}>
        <Excalidraw
          excalidrawAPI={setApi}
          handleKeyboardGlobally
          UIOptions={UI_OPTIONS}
          onChange={(elements) => {
            const adapter = adapterRef.current;
            if (!adapter || !api) return;
            // Freedraw is ink-core's alone: leave the tool as soon as it is chosen.
            if (api.getAppState().activeTool.type === "freedraw") {
              api.setActiveTool({ type: "selection" });
            }
            adapter.reconcile(elements);
          }}
          onPaste={(data) => !data.elements?.some((e) => e.type === "freedraw")}
        />
      </div>
      <canvas ref={overlay} className="overlay" aria-hidden="true" />
      <div ref={controls} className="controls" role="toolbar" aria-label="Ink controls">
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
            onChange={(e) => {
              started?.hook.setMode(e.target.checked ? "navigate" : "draw");
            }}
          />
          Excalidraw tools (navigate mode: mouse and touch go to Excalidraw, a pen still inks)
        </label>
        <output className="status">{status}</output>
      </div>
    </>
  );
}

const root = document.getElementById("root");
if (!root) throw new Error("#root missing");
createRoot(root).render(<App />);
