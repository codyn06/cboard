import type { Mode } from "@cboard/board-protocol";
import {
  CaptureUpdateAction,
  convertToExcalidrawElements,
  Excalidraw,
} from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import type { ExcalidrawImperativeAPI } from "@excalidraw/excalidraw/types";
import { useEffect, useRef, useState } from "react";
import { checkImage, sha256Hex } from "./files.js";
import { BoardSync, type SyncStatus } from "./sync.js";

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

export default function BoardCanvas(props: {
  boardId: string;
  initialMode: Mode;
  csrf: () => string | null;
  onStatus: (status: SyncStatus) => void;
}) {
  const { boardId, initialMode, csrf, onStatus } = props;
  const [api, setApi] = useState<ExcalidrawImperativeAPI | null>(null);
  const [mode, setMode] = useState<Mode>(initialMode);
  const sync = useRef<BoardSync | null>(null);
  // Keep callbacks current without restarting the connection.
  const latest = useRef({ csrf, onStatus });
  latest.current = { csrf, onStatus };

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
        onChange={(elements, _appState, files) => {
          sync.current?.sceneChanged(elements, files);
        }}
        onPointerUpdate={({ pointer }) => {
          sync.current?.pointerMoved(pointer);
        }}
      />
    </div>
  );
}
