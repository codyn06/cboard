import {
  StoreUnavailableError,
  type ChunkStore,
  type ManagedStoreEvents,
  type NewStroke,
  type StoreState,
} from "../store.js";
import type { StoredChunk, StoredStroke, TerminalState } from "../types.js";
import type { InkJournal } from "./journal.js";

/**
 * The `ChunkStore` an ink session writes through when strokes must be journaled durably. The
 * journal opens asynchronously (IndexedDB), so this owns that lifecycle the way
 * `ManagedIdbStore` does: capture never waits on it, calls fail fast with `StoreUnavailableError`
 * until the journal is open (the recorder queues and retries them), and `available` fires on
 * success. Every accepted chunk goes through `InkJournal.append`, which persists the chunk and
 * its immutable retry envelope in one transaction (INV-2).
 */
export class ManagedJournalStore implements ChunkStore {
  private current: InkJournal | null = null;
  private state: StoreState = "opening";
  private stopped = false;
  /** Counts reported before the journal opened; handed over once it does. */
  private readonly early = new Map<string, number>();

  constructor(
    private readonly open: () => Promise<InkJournal>,
    private readonly events: ManagedStoreEvents,
  ) {}

  get status(): StoreState {
    return this.state;
  }

  /** The open journal, or null while opening or after a failed open or `close`. */
  get journal(): InkJournal | null {
    return this.current;
  }

  /** Wire to `RecorderEvents.captured`; feeds the confirmed <= durable <= captured invariant. */
  noteCaptured(strokeId: string, accepted: number): void {
    if (this.current) this.current.noteCaptured(strokeId, accepted);
    else this.early.set(strokeId, (this.early.get(strokeId) ?? 0) + accepted);
  }

  /** Starts the open; resolves immediately and reports through `available` or `error`. */
  start(): void {
    this.set("opening");
    this.open().then(
      (journal) => {
        if (this.stopped) return;
        for (const [id, n] of this.early) journal.noteCaptured(id, n);
        this.early.clear();
        this.current = journal;
        this.set("open");
        this.events.available(true);
      },
      (error: unknown) => {
        this.set("closed");
        this.events.error(error);
      },
    );
  }

  close(): void {
    this.stopped = true;
    this.current = null;
    this.set("closed");
  }

  append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null): Promise<void> {
    return this.with((j) => j.append(stroke, chunk, terminal));
  }

  seal(strokeId: string, terminal: TerminalState): Promise<void> {
    return this.with((j) => j.seal(strokeId, terminal));
  }

  recover(exclude?: ReadonlySet<string>): Promise<string[]> {
    return this.with((j) => j.recover(exclude));
  }

  strokes(): Promise<StoredStroke[]> {
    return this.current ? this.current.strokes() : Promise.resolve([]);
  }

  stroke(strokeId: string): Promise<StoredStroke | null> {
    return this.current ? this.current.stroke(strokeId) : Promise.resolve(null);
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return this.with((j) => j.chunks(strokeId));
  }

  private with<T>(run: (journal: InkJournal) => Promise<T>): Promise<T> {
    if (!this.current) return Promise.reject(new StoreUnavailableError(this.state));
    return run(this.current);
  }

  private set(state: StoreState): void {
    this.state = state;
    this.events.state(state);
  }
}
