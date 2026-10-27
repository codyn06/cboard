import type { Camera } from "@cboard/ink-core";
import type { BoardCamera } from "./camera.js";
import type { BoardController, MoveResult } from "./controller.js";
import type { TextEditor, EditorState } from "./editor.js";
import type { InkLayer } from "./ink-layer.js";
import type { NodeLayers } from "./layers.js";
import type { Scene } from "./scene.js";

/** Dev-only inspection and driving hook (`window.__board`, `?test=1`); absent from builds. */
export interface BoardTestHook {
  records(): unknown[];
  record(id: string): unknown;
  selection(): string[];
  select(ids: string[]): void;
  move(ids: string[], dx: number, dy: number): MoveResult;
  setLocked(ids: string[], locked: boolean): number;
  addFrame(id: string, box: { x: number; y: number; w: number; h: number }): void;
  addText(text: string, at: { x: number; y: number }): string;
  connect(from: string, to: string): string;
  undo(): string | null;
  undoLabels(): string[];
  edit(id: string): boolean;
  editor(): EditorState;
  message(): string;
  focusedId(): string | null;
  focusNode(id: string): void;
  renderNow(): void;
  visibleElements(): number;
  elementBox(id: string): { x: number; y: number; width: number; height: number } | null;
  line(id: string): { ax: number; ay: number; bx: number; by: number } | null;
  toBoard(sx: number, sy: number): { x: number; y: number };
  toScreen(bx: number, by: number): { x: number; y: number };
  camera(): Camera;
  inkPixel(sx: number, sy: number): number[];
  inkSurface(): ReturnType<InkLayer["backing"]>;
  inkCount(frameId: string): number | null;
  readingOrder(): readonly string[];
  layerOrder(): string[];
}

declare global {
  interface Window {
    __board?: BoardTestHook;
  }
}

export interface BoardTestParts {
  scene: Scene;
  camera: BoardCamera;
  board: BoardController;
  ink: InkLayer;
  layers: NodeLayers;
  editor: TextEditor;
  surface: HTMLElement;
  render(): void;
}

export function installBoardTestHook(p: BoardTestParts): void {
  const hook: BoardTestHook = {
    records: () => [...p.scene.ids()].map((id) => p.scene.record(id)),
    record: (id) => p.scene.record(id),
    selection: () => [...p.board.selection],
    select: (ids) => {
      p.board.select(ids);
    },
    move: (ids, dx, dy) => p.board.moveBy(ids, dx, dy),
    setLocked: (ids, locked) => p.board.setLocked(ids, locked),
    addFrame: (id, box) => {
      p.scene.add({ kind: "frame", id, locked: false, parent: null, name: id, box });
      p.scene.adoptAll();
    },
    addText: (text, at) => p.board.addText(text, at),
    connect: (from, to) => p.board.connect(from, to),
    undo: () => p.board.undo.undo(),
    undoLabels: () => p.board.undo.labels(),
    edit: (id) => p.editor.open(id),
    editor: () => p.editor.state(),
    message: () => p.board.lastMessage,
    focusedId: () => p.layers.focusedId(),
    focusNode: (id) => {
      p.layers.focusNode(id);
    },
    renderNow: () => {
      p.render();
    },
    visibleElements: () => p.layers.visibleCount(),
    elementBox: (id) => {
      const r = p.layers.elementOf(id)?.getBoundingClientRect();
      return r ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;
    },
    line: (id) => p.scene.line(id),
    toBoard: (sx, sy) => p.camera.toBoard(sx, sy),
    toScreen: (bx, by) => p.camera.toScreen(bx, by),
    camera: () => p.camera.get(),
    inkPixel: (sx, sy) => p.ink.pixelAt(sx, sy),
    inkSurface: () => p.ink.backing(),
    inkCount: (id) => {
      const box = p.scene.box(id);
      return box ? p.ink.countIn(box) : null;
    },
    readingOrder: () => p.scene.readingOrder(),
    layerOrder: () => [...p.surface.children].map((c) => c.getAttribute("class") ?? ""),
  };
  window.__board = hook;
}
