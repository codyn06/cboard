import type { BoardCamera } from "./camera.js";
import type { BoardController } from "./controller.js";

export interface EditorState {
  open: boolean;
  target: string | null;
  value: string;
  composing: boolean;
}

/**
 * Plain-text editing in a native textarea laid over the node. Enter commits, Escape cancels,
 * Shift+Enter inserts a newline. While an IME composition is active Enter and Escape belong
 * to the IME and are ignored here (compositionstart/end, KeyboardEvent.isComposing and the
 * legacy keyCode 229 are all honoured). Locked text refuses to open.
 */
export class TextEditor {
  private area: HTMLTextAreaElement | null = null;
  private target: string | null = null;
  private original = "";
  private composing = false;
  private closing = false;
  private offCamera: (() => void) | null = null;

  constructor(
    private readonly host: HTMLElement,
    private readonly camera: BoardCamera,
    private readonly board: BoardController,
    private readonly onClose: () => void,
    private readonly onOpen: (id: string) => void,
  ) {}

  get editing(): string | null {
    return this.area ? this.target : null;
  }

  state(): EditorState {
    return {
      open: this.area !== null,
      target: this.target,
      value: this.area?.value ?? "",
      composing: this.composing,
    };
  }

  open(id: string): boolean {
    const node = this.board.scene.get(id);
    if (node?.kind !== "text") return false;
    if (node.locked) {
      this.board.announce("Cannot edit: text is locked");
      return false;
    }
    this.finish(true);
    const area = document.createElement("textarea");
    area.className = "text-editor";
    area.setAttribute("aria-label", "Edit text. Enter commits, Escape cancels.");
    area.value = node.text;
    this.original = node.text;
    this.target = id;
    this.area = area;
    this.composing = false;
    this.closing = false;
    area.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    area.addEventListener("compositionend", () => {
      this.composing = false;
    });
    area.addEventListener("keydown", (e) => {
      if (this.composing || e.isComposing || e.key === "Process") return;
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        this.finish(true);
      } else if (e.key === "Escape") {
        e.preventDefault();
        this.finish(false);
      }
      e.stopPropagation();
    });
    area.addEventListener("blur", () => {
      this.finish(true);
    });
    this.host.append(area);
    this.place();
    this.offCamera = this.camera.onChange(() => {
      this.place();
    });
    this.onOpen(id);
    area.focus();
    area.select();
    return true;
  }

  private place(): void {
    const area = this.area;
    const node = this.target ? this.board.scene.get(this.target) : undefined;
    if (!area || node?.kind !== "text") return;
    const s = this.camera.toScreen(node.box.x, node.box.y);
    const z = this.camera.zoom;
    area.style.left = `${String(s.x)}px`;
    area.style.top = `${String(s.y)}px`;
    area.style.width = `${String(Math.max(node.box.w, 120) * z)}px`;
    area.style.height = `${String(Math.max(node.box.h, 28) * z)}px`;
    area.style.fontSize = `${String(16 * z)}px`;
  }

  /** Commit or cancel, then remove the editor. Re-entrant safe (blur fires on removal). */
  finish(commit: boolean): void {
    const area = this.area;
    const id = this.target;
    if (!area || id === null || this.closing) return;
    this.closing = true;
    const value = area.value;
    this.offCamera?.();
    this.offCamera = null;
    this.area = null;
    this.target = null;
    this.composing = false;
    area.remove();
    if (commit) this.board.commitText(id, this.original, value);
    this.onClose();
  }
}
