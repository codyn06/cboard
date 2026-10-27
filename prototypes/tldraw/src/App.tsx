import { IdbChunkStore, InkSession, type InkPrototypeHook } from "@cboard/ink-core";
import { useCallback, useRef, useState, type CSSProperties } from "react";
import { Tldraw, type Editor, type TLShape } from "tldraw";
import "tldraw/tldraw.css";
import { inkMeta, TldrawAdapter } from "./adapter.js";
import { InkShapeUtil, INK_SHAPE } from "./inkShape.js";
import { installProbe } from "./probe.js";

const shapeUtils = [InkShapeUtil];
const visibility = (shape: TLShape) => (inkMeta(shape)?.hidden ? "hidden" : "inherit");
const fill: CSSProperties = { position: "absolute", inset: 0 };

/**
 * tldraw renders; ink-core captures and stores. The capture element and live overlay share
 * the editor container's top-left, which is page (0,0) at tldraw's default camera.
 */
export function App() {
  const captureRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const editorRef = useRef<Editor | null>(null);
  const latestRef = useRef<string | null>(null);
  const [hook, setHook] = useState<InkPrototypeHook | null>(null);
  const [drawing, setDrawing] = useState(true);
  const [message, setMessage] = useState("starting");

  const onMount = useCallback((editor: Editor) => {
    editorRef.current = editor;
    const capture = captureRef.current;
    const overlay = overlayRef.current;
    if (!capture || !overlay) throw new Error("capture layers not mounted");
    const stopListening = editor.store.listen(
      ({ changes }) => {
        for (const record of Object.values(changes.added)) {
          if (record.typeName === "shape" && record.type === INK_SHAPE) {
            latestRef.current = record.props.strokeId;
          }
        }
      },
      { scope: "document" },
    );
    let disposed = false;
    let detach: (() => void) | null = null;
    const boot = async () => {
      const store = await IdbChunkStore.open();
      const session = new InkSession({
        store,
        captureElement: capture,
        overlayCanvas: overlay,
        toCanvas: (x, y) => editor.screenToPage({ x, y }),
        toScreen: (x, y) => editor.pageToViewport({ x, y }),
        adapter: new TldrawAdapter(editor),
      });
      const stop = await session.start();
      if (disposed) {
        stop();
        return;
      }
      detach = stop;
      const ready = session.hook();
      window.__ink = ready;
      installProbe(editor);
      setHook(ready);
      setMessage(`ready; recovered ${String(ready.recovered.length)} interrupted stroke(s)`);
    };
    boot().catch((error: unknown) => {
      console.error(error);
      setMessage(`start failed: ${String(error)}`);
    });
    return () => {
      disposed = true;
      detach?.();
      stopListening();
    };
  }, []);

  /** The selected ink stroke if tldraw has one selected, otherwise the most recent stroke. */
  const target = (): string | null => {
    const selected = editorRef.current?.getOnlySelectedShape();
    return (selected && inkMeta(selected)?.cboardStroke) ?? latestRef.current;
  };

  const act = (label: string, run: (h: InkPrototypeHook, id: string) => Promise<string>) => () => {
    const id = target();
    if (!hook || !id) {
      setMessage(`${label}: no stroke yet`);
      return;
    }
    run(hook, id).then(
      (result) => {
        setMessage(`${label} ${id.slice(0, 8)}: ${result}`);
      },
      (error: unknown) => {
        setMessage(`${label} failed: ${String(error)}`);
      },
    );
  };

  const caps = hook?.capabilities;
  const capText = caps
    ? `coalesced ${caps.coalesced ? "supported" : "fallback (event point only)"}; predicted ${
        caps.predicted ? "supported" : "fallback (none drawn)"
      }`
    : "capabilities pending";

  return (
    <div style={{ position: "fixed", inset: 0 }}>
      <div style={fill}>
        <Tldraw hideUi shapeUtils={shapeUtils} getShapeVisibility={visibility} onMount={onMount} />
      </div>
      <div
        ref={captureRef}
        data-testid="ink-capture"
        style={{ ...fill, zIndex: 400, pointerEvents: drawing ? "auto" : "none" }}
      />
      <canvas
        ref={overlayRef}
        style={{ ...fill, zIndex: 401, width: "100%", height: "100%", pointerEvents: "none" }}
      />
      <div
        style={{
          position: "absolute",
          left: 12,
          bottom: 12,
          zIndex: 500,
          display: "flex",
          flexDirection: "column",
          gap: 6,
          padding: 8,
          background: "rgba(255,255,255,0.92)",
          border: "1px solid #d1d5db",
          borderRadius: 6,
          font: "12px system-ui, sans-serif",
          maxWidth: 360,
        }}
      >
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          <button
            onClick={act("Recognize", (h, id) =>
              h.recognize(id).then((s) => `score ${s.toFixed(3)}`),
            )}
          >
            Recognize
          </button>
          <button
            onClick={act("Clean up", (h, id) =>
              h.applyCleanup(id).then(() => "fitted rectangle shown"),
            )}
          >
            Clean up
          </button>
          <button
            onClick={act("Show original", (h, id) =>
              h.showOriginal(id).then(() => "original shown"),
            )}
          >
            Show original
          </button>
          <button
            onClick={() => {
              hook?.undo().then(
                () => {
                  setMessage("undo");
                },
                (error: unknown) => {
                  setMessage(`undo failed: ${String(error)}`);
                },
              );
            }}
          >
            Undo
          </button>
          <button
            onClick={() => {
              setDrawing((d) => !d);
            }}
          >
            {drawing ? "Mode: draw" : "Mode: navigate"}
          </button>
        </div>
        <div data-testid="ink-status">{capText}</div>
        <div>{message}</div>
      </div>
    </div>
  );
}
