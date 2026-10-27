/**
 * Chronological presentation undo: one stack over board commands (move, add, lock, text) and
 * ink cleanup steps. It changes how things are shown and never deletes ink chunks. It is
 * separate from future governed semantic undo (UND-*), which goes through domain operations.
 */
export interface UndoEntry {
  label: string;
  undo(): void;
}

export class UndoStack {
  private readonly entries: UndoEntry[] = [];
  private readonly listeners = new Set<() => void>();

  get depth(): number {
    return this.entries.length;
  }

  labels(): string[] {
    return this.entries.map((e) => e.label);
  }

  onChange(listener: () => void): void {
    this.listeners.add(listener);
  }

  push(entry: UndoEntry): void {
    this.entries.push(entry);
    this.emit();
  }

  /** Reverts the most recent step of any kind; returns its label, or null when empty. */
  undo(): string | null {
    const entry = this.entries.pop();
    if (!entry) return null;
    entry.undo();
    this.emit();
    return entry.label;
  }

  private emit(): void {
    for (const l of this.listeners) l();
  }
}
