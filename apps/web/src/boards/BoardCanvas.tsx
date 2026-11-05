import type { Mode } from "@cboard/board-protocol";
import {
  CaptureUpdateAction,
  convertToExcalidrawElements,
  Excalidraw,
} from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import { useEffect, useRef, useState } from "react";
import { useCommand } from "../shell/commands.js";
import { checkImage, sha256Hex } from "./files.js";
import { BoardSync, type ElementAuthor, type SyncStatus } from "./sync.js";

// Fonts are served by this app (vite.config.ts copies Excalidraw's dist fonts to /fonts), so
// Excalidraw never falls back to its CDN.
window.EXCALIDRAW_ASSET_PATH = "/";

// Hoisted: a new object per render makes Excalidraw's UI tunnels re-render without end.
const UI_OPTIONS = {
  canvasActions: { loadScene: false, saveToActiveFile: false, export: false as const },
} as const;

const UNLABELLED: [string, string][] = [[".main-menu-trigger", "Main menu"]];

/** Content address for an inserted image (board-protocol: fileId = sha256 of the bytes). */
async function idForFile(file: File): Promise<string> {
  checkImage(file.type, file.size);
  return sha256Hex(await file.arrayBuffer());
}

/**
 * Test and measurement hook; only in the Vite dev server or in a build made with
 * VITE_CBOARD_TEST_HOOK=1 (never switchable from a URL).
 */
export interface BoardTestHook {
  api: ExcalidrawImperativeAPI;
  sync: BoardSync;
  convertToExcalidrawElements: typeof convertToExcalidrawElements;
  CaptureUpdateAction: typeof CaptureUpdateAction;
}
declare global {
  interface Window {
    EXCALIDRAW_ASSET_PATH?: string | string[];
    __cboardBoard?: BoardTestHook;
  }
}
const testHookEnabled = () => import.meta.env.DEV || import.meta.env.VITE_CBOARD_TEST_HOOK === "1";

/**
 * Link policy. Board content (including remote and agent elements) is untrusted: only plain
 * http(s) links open, in a new context without opener or referrer.
 */
function openLinkSafely(
  element: { link: string | null },
  event: CustomEvent<{ nativeEvent: MouseEvent | React.PointerEvent<HTMLCanvasElement> }>,
): void {
  event.preventDefault();
  if (!element.link) return;
  let url: URL;
  try {
    url = new URL(element.link, location.href);
  } catch {
    return;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return;
  window.open(url.href, "_blank", "noopener,noreferrer");
}

/** What the board bar shows about the canvas: pen mode and the one selected element. */
export interface BoardView {
  penMode: boolean;
  selection: { id: string; type: string; version: number; author: ElementAuthor | null } | null;
}

export default function BoardCanvas(props: {
  boardId: string;
  initialMode: Mode;
  csrf: () => string | null;
  onStatus: (status: SyncStatus) => void;
  onView?: (view: BoardView) => void;
}) {
  const { boardId, initialMode, csrf, onStatus } = props;
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [mode, setMode] = useState<Mode>(initialMode);
  const sync = useRef<BoardSync | null>(null);
  // Keep callbacks current without restarting the connection.
  const latest = useRef({ csrf, onStatus, onView: props.onView });
  latest.current = { csrf, onStatus, onView: props.onView };
  const lastView = useRef("");

  // Commands for the board bar and the command palette.
  useCommand("fit", () => {
    api?.scrollToContent(undefined, {
      fitToContent: true,
      animate: !window.matchMedia("(prefers-reduced-motion: reduce)").matches,
    });
  });
  useCommand("pen-mode", () => {
    if (!api) return;
    // Pen mode: the pen draws and a finger moves the board (palm rejection on tablets).
    api.updateScene({ appState: { penMode: !api.getAppState().penMode } });
  });

  /** Reports pen mode and the single selected element, only when they change. */
  const reportView = (
    elements: readonly { id: string; type: string; version: number; isDeleted: boolean }[],
    appState: { penMode: boolean; selectedElementIds: Readonly<Record<string, true>> },
  ) => {
    const ids = Object.keys(appState.selectedElementIds);
    const one =
      ids.length === 1 ? elements.find((e) => e.id === ids[0] && !e.isDeleted) : undefined;
    const view: BoardView = {
      penMode: appState.penMode,
      selection: one
        ? {
            id: one.id,
            type: one.type,
            version: one.version,
            author: sync.current?.elementAuthor(one.id) ?? null,
          }
        : null,
    };
    const key = JSON.stringify(view);
    if (key === lastView.current) return;
    lastView.current = key;
    latest.current.onView?.(view);
  };

  useEffect(() => {
    if (!api) return;
    const binding = new BoardSync({
      boardId,
      api,
      initialMode,
      csrf: () => latest.current.csrf(),
      onStatus: (status) => {
        setMode(status.mode);
        latest.current.onStatus(status);
      },
    });
    sync.current = binding;
    if (testHookEnabled())
      window.__cboardBoard = {
        api,
        sync: binding,
        convertToExcalidrawElements,
        CaptureUpdateAction,
      };
    binding.start();
    const hide = () => {
      binding.flushNow();
    };
    window.addEventListener("pagehide", hide);
    return () => {
      window.removeEventListener("pagehide", hide);
      binding.stop();
      sync.current = null;
      if (window.__cboardBoard?.sync === binding) delete window.__cboardBoard;
    };
  }, [api, boardId, initialMode]);

  // Excalidraw 0.18.1 renders unlabelled icon buttons (the main menu trigger has no
  // accessible name; axe "button-name", critical). Name them without touching Excalidraw.
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const root = host.current;
    if (!root) return;
    const label = () => {
      for (const [selector, name] of UNLABELLED)
        for (const el of root.querySelectorAll(selector))
          if (!el.getAttribute("aria-label") && !el.textContent.trim())
            el.setAttribute("aria-label", name);
    };
    label();
    const observer = new MutationObserver(label);
    observer.observe(root, { childList: true, subtree: true });
    return () => {
      observer.disconnect();
    };
  }, []);

  return (
    <div className="board-canvas" data-mode={mode} data-testid="board-canvas" ref={host}>
      <Excalidraw
        excalidrawAPI={setApi}
        viewModeEnabled={mode === "read"}
        isCollaborating
        UIOptions={UI_OPTIONS}
        generateIdForFile={idForFile}
        validateEmbeddable={false}
        onLinkOpen={openLinkSafely}
        onChange={(elements, appState, files) => {
          sync.current?.sceneChanged(elements, files);
          reportView(elements, appState);
        }}
        onPointerUpdate={({ pointer }) => {
          sync.current?.pointerMoved(pointer);
        }}
      />
    </div>
  );
}
