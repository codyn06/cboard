/**
 * The part of apps/web's board test hook (`window.__cboardBoard`, BoardCanvas.tsx; enabled in
 * the Vite dev server or a build made with VITE_CBOARD_TEST_HOOK=1) that the board specs use, typed structurally so this
 * project does not compile Excalidraw's declaration files.
 */
export interface HookElement {
  id: string;
  type: string;
  version: number;
  versionNonce: number;
  x: number;
  y: number;
  width: number;
  height: number;
  isDeleted: boolean;
  fileId?: string | null;
}

export interface BoardTestHook {
  api: {
    getSceneElements(): HookElement[];
    getSceneElementsIncludingDeleted(): HookElement[];
    getAppState(): {
      scrollX: number;
      scrollY: number;
      width: number;
      height: number;
      zoom: { value: number };
      activeTool: { type: string };
      penMode: boolean;
      shouldCacheIgnoreZoom: boolean;
      collaborators: Map<string, { username?: string; pointer?: { x: number; y: number } }>;
    };
    getFiles(): Record<string, unknown>;
    updateScene(scene: {
      elements?: readonly HookElement[];
      appState?: Record<string, unknown>;
      captureUpdate?: unknown;
    }): void;
  };
  sync: {
    currentStatus(): { unacked: number; elementCount: number };
    metrics: {
      acks: { clientOpId: string; size: number; ms: number }[];
      received: { id: string; version: number; at: number }[];
      opsSent: number;
      elementsSent: number;
    };
  };
  convertToExcalidrawElements: (
    elements: {
      type: "rectangle";
      id: string;
      x: number;
      y: number;
      width: number;
      height: number;
    }[],
  ) => HookElement[];
  CaptureUpdateAction: { IMMEDIATELY: unknown; NEVER: unknown; EVENTUALLY: unknown };
}

declare global {
  interface Window {
    __cboardBoard?: BoardTestHook;
  }
}
