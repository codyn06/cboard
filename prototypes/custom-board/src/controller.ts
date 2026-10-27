import type { CanonicalRef } from "@cboard/contracts";
import type { InkLayer } from "./ink-layer.js";
import type { Scene, Snapshot } from "./scene.js";
import type { UndoStack } from "./undo.js";

export interface MoveResult {
  moved: boolean;
  reason: string | null;
}

/** A pointer drag in progress: placements are absolute from the start, so never cumulative. */
export interface Drag {
  update(dx: number, dy: number): void;
  end(dx: number, dy: number): void;
}

export const CARD_SIZE = { w: 200, h: 70 } as const;

let counter = 0;
const newId = (prefix: string): string =>
  `${prefix}-${crypto.randomUUID().slice(0, 8)}-${String(++counter)}`;

/**
 * Board commands and selection. Every command that changes the board pushes one undo step
 * (presentation undo); locked nodes and ink refuse moves and edits (WB-11, INV-2).
 */
export class BoardController {
  private selected = new Set<string>();
  private readonly listeners = new Set<() => void>();
  lastMessage = "";

  constructor(
    readonly scene: Scene,
    private readonly ink: InkLayer,
    readonly undo: UndoStack,
    private readonly say: (message: string) => void,
  ) {
    scene.onChange(() => {
      // Undo may remove a selected node.
      const gone = [...this.selected].filter((id) => !scene.get(id) && !ink.has(id));
      if (gone.length > 0) {
        for (const id of gone) this.selected.delete(id);
        this.emit();
      }
    });
  }

  get selection(): ReadonlySet<string> {
    return this.selected;
  }

  onChange(listener: () => void): void {
    this.listeners.add(listener);
  }

  announce(message: string): void {
    this.lastMessage = message;
    this.say(message);
  }

  isLocked(id: string): boolean {
    const n = this.scene.get(id);
    return n ? n.locked : true;
  }

  describe(id: string): string {
    const n = this.scene.get(id);
    if (!n) return "ink stroke";
    return n.kind === "frame" ? `frame ${n.name}` : n.kind;
  }

  select(ids: Iterable<string>, mode: "replace" | "toggle" | "add" = "replace"): void {
    const next = mode === "replace" ? new Set<string>() : new Set(this.selected);
    for (const id of ids) {
      if (mode === "toggle" && next.has(id)) next.delete(id);
      else next.add(id);
    }
    this.selected = next;
    this.emit();
  }

  clearSelection(): void {
    if (this.selected.size === 0) return;
    this.selected = new Set();
    this.emit();
  }

  /** Starts a drag of `ids`; null (with a message) when any part is locked or is ink. */
  beginDrag(ids: Iterable<string>): Drag | null {
    const plan = this.scene.moveSet(ids);
    if (plan.blockedBy !== null) {
      this.announce(`Cannot move: ${this.describe(plan.blockedBy)} is locked`);
      return null;
    }
    if (plan.ids.size === 0) return null;
    const before: Snapshot = this.scene.snapshot(plan.ids);
    return {
      update: (dx, dy) => {
        this.scene.applyOffset(before, dx, dy);
      },
      end: (dx, dy) => {
        if (dx === 0 && dy === 0) return;
        this.scene.applyOffset(before, dx, dy);
        this.scene.reparent(plan.ids);
        this.undo.push({
          label: "move",
          undo: () => {
            this.scene.restore(before);
          },
        });
      },
    };
  }

  /** A discrete move (arrow keys, test hook): one command, one undo step. */
  moveBy(ids: Iterable<string>, dx: number, dy: number): MoveResult {
    const drag = this.beginDrag(ids);
    if (!drag) return { moved: false, reason: this.lastMessage || "nothing to move" };
    drag.end(dx, dy);
    return { moved: true, reason: null };
  }

  /** Locks or unlocks scene nodes. Ink is always locked and cannot be unlocked. */
  setLocked(ids: Iterable<string>, locked: boolean): number {
    const changes: { id: string; was: boolean }[] = [];
    for (const id of ids) {
      const n = this.scene.get(id);
      if (n && n.locked !== locked) changes.push({ id, was: n.locked });
    }
    for (const c of changes) this.scene.setLocked(c.id, locked);
    if (changes.length > 0) {
      this.undo.push({
        label: locked ? "lock" : "unlock",
        undo: () => {
          for (const c of changes) this.scene.setLocked(c.id, c.was);
        },
      });
    }
    return changes.length;
  }

  addText(text: string, at: { x: number; y: number }): string {
    const id = newId("text");
    this.scene.add({
      kind: "text",
      id,
      locked: false,
      parent: this.scene.frameAt(at.x, at.y),
      text,
      box: { x: at.x, y: at.y, w: 100, h: 28 },
    });
    this.scene.setText(id, text);
    this.undo.push({
      label: "add text",
      undo: () => {
        this.scene.remove(id);
      },
    });
    return id;
  }

  addCard(ref: CanonicalRef, at: { x: number; y: number }): string {
    const id = newId("card");
    this.scene.add({
      kind: "card",
      id,
      locked: false,
      parent: this.scene.frameAt(at.x + CARD_SIZE.w / 2, at.y + CARD_SIZE.h / 2),
      ref,
      box: { x: at.x, y: at.y, ...CARD_SIZE },
    });
    this.undo.push({
      label: "add card",
      undo: () => {
        this.scene.remove(id);
      },
    });
    return id;
  }

  /** A straight visual connector between two cards (WB-09): never an evidence relationship. */
  connect(from: string, to: string): string {
    const id = newId("conn");
    this.scene.add({ kind: "connector", id, locked: false, parent: null, from, to });
    this.undo.push({
      label: "connect",
      undo: () => {
        this.scene.remove(id);
      },
    });
    return id;
  }

  /** Commit of an edited text; refused (false) when the text is locked. */
  commitText(id: string, before: string, after: string): boolean {
    if (before === after) return true;
    if (!this.scene.setText(id, after)) {
      this.announce("Cannot edit: text is locked");
      return false;
    }
    this.undo.push({
      label: "edit text",
      undo: () => {
        this.scene.setText(id, before);
      },
    });
    return true;
  }

  private emit(): void {
    for (const l of this.listeners) l();
  }
}
