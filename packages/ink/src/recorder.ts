import { newId } from "@cboard/contracts";
import type { CaptureSink, PointsResult } from "./capture.js";
import { chunkDigest } from "./digest.js";
import {
  ChunkConflictError,
  ChunkOrderError,
  StrokeSealedError,
  TerminalConflictError,
  type ChunkStore,
  type NewStroke,
} from "./store.js";
import type { InkPoint, PointerKind, TerminalState } from "./types.js";

/** Contract bound: confirmed points reach local storage at most 100 ms apart. */
export const MAX_FLUSH_GAP_MS = 100;
/** Flush period, leaving headroom under the bound for the IndexedDB write itself. */
export const FLUSH_INTERVAL_MS = 50;

/**
 * Persistence budget (correction 2a/2b). Automatic retries are finite; after the last one
 * the recorder stops retrying on its own and keeps everything unsaved in memory until the
 * user presses Retry or exports it. The point budget is enforced on every batch, so
 * accepted-but-unsaved points never exceed `hardPoints`.
 */
export interface RecorderLimits {
  /** Warning threshold for unsaved points; capture resumes once below it again. */
  softPoints: number;
  /** Hard cap: the active stroke is interrupted before accepting a point past it. */
  hardPoints: number;
  /** Automatic attempts per queued write before the state becomes `failed`. */
  maxAttempts: number;
  baseDelayMs: number;
  maxDelayMs: number;
}

/** 8 attempts at 100, 200, 400, 800, 1600, 3200, 5000 ms gaps: about 11 s of retrying. */
export const DEFAULT_LIMITS: RecorderLimits = {
  softPoints: 40_000,
  hardPoints: 50_000,
  maxAttempts: 8,
  baseDelayMs: 100,
  maxDelayMs: 5_000,
};

export interface FlushRecord {
  stroke_id: string;
  index: number;
  points: number;
  /** When the chunk's first point was captured, cut from the buffer, and committed. */
  captured_at: number;
  cut_at: number;
  committed_at: number;
  /** Attempts the commit took (1 = first try). */
  attempts: number;
}

export type SaveState = "saved" | "saving" | "retrying" | "failed";

/** What the visible save status shows. Unsaved ink is never silently discarded. */
export interface SaveStatus {
  state: SaveState;
  unsavedPoints: number;
  unsavedStrokes: number;
  /** Attempts made on the write at the head of the queue. */
  attempts: number;
  /** New strokes are refused until unsaved points fall below the soft limit. */
  capturePaused: boolean;
  nearLimit: boolean;
  lastError: string | null;
}

/** Thrown into `events.error` when the automatic retry budget is exhausted. */
export class SaveFailedError extends Error {
  constructor(attempts: number, cause: string) {
    super(`ink not saved after ${String(attempts)} attempts: ${cause}`);
    this.name = "SaveFailedError";
  }
}

export interface RecorderEvents {
  /** Transient prediction for the overlay; never stored. */
  predicted?(points: InkPoint[]): void;
  /** Confirmed points of the stroke in progress, for live drawing. */
  live?(strokeId: string, points: readonly InkPoint[]): void;
  /** A chunk or seal committed; the adapter re-renders that stroke from the store. */
  committed?(strokeId: string): void;
  /** Points accepted into a stroke before they are durable; feeds the count invariants. */
  captured?(strokeId: string, accepted: number): void;
  status?(status: SaveStatus): void;
  error(error: unknown): void;
}

/** A queued chunk; id and points are fixed at cut time so every retry is identical. */
interface AppendWrite {
  kind: "append";
  stroke: NewStroke;
  index: number;
  id: string;
  points: InkPoint[];
  digest: string | null;
  terminal: TerminalState | null;
  capturedAt: number;
  cutAt: number;
}

interface SealWrite {
  kind: "seal";
  stroke: NewStroke;
  terminal: TerminalState;
}

type Write = AppendWrite | SealWrite;

interface Current {
  stroke: NewStroke;
  nextIndex: number;
  buffer: InkPoint[];
  firstBufferedAt: number;
  all: InkPoint[];
}

/** Unsaved ink as exported for the user (recovery path for persistent failures). */
export interface UnsavedStroke {
  stroke: NewStroke;
  /** Terminal state still to be recorded, or null while open. */
  terminal: TerminalState | null;
  chunks: { index: number; id: string; points: readonly InkPoint[] }[];
}

/** Errors a retry cannot fix: the stored data disagrees with this write. */
const PERMANENT = [ChunkConflictError, TerminalConflictError, StrokeSealedError, ChunkOrderError];

const describe = (error: unknown): string =>
  error instanceof Error ? `${error.name}: ${error.message}` : String(error);

/**
 * Bridges capture to the chunk store. Confirmed points are buffered and cut into chunks every
 * FLUSH_INTERVAL_MS; one queue drains them in order so chunk indexes stay contiguous. A failed
 * write stays at the head of the queue and is retried with the identical chunk.
 */
export class StrokeRecorder implements CaptureSink {
  readonly flushes: FlushRecord[] = [];
  private current: Current | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly queue: Write[] = [];
  private draining = false;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private attempts = 0;
  private state: SaveState = "saved";
  private paused = false;
  private lastError: string | null = null;
  private waiters: (() => void)[] = [];

  constructor(
    private readonly store: ChunkStore,
    private readonly events: RecorderEvents,
    private readonly coordinateSpace = "board",
    private readonly clock: () => number = () => performance.now(),
    readonly limits: RecorderLimits = DEFAULT_LIMITS,
  ) {}

  /** Starts a stroke; refused (false) while capture is paused by the point budget. */
  begin(pointer: PointerKind): boolean {
    if (this.paused) {
      this.emit();
      return false;
    }
    this.current = {
      stroke: { stroke_id: newId(), pointer_type: pointer, coordinate_space: this.coordinateSpace },
      nextIndex: 0,
      buffer: [],
      firstBufferedAt: 0,
      all: [],
    };
    return true;
  }

  points(points: InkPoint[]): PointsResult {
    const current = this.current;
    if (!current) return "ignored";
    if (points.length === 0) return "ok";
    const room = this.limits.hardPoints - this.unsavedPoints();
    const accepted = points.length > room ? points.slice(0, Math.max(0, room)) : points;
    if (accepted.length > 0) {
      if (current.buffer.length === 0) current.firstBufferedAt = this.clock();
      current.buffer.push(...accepted);
      current.all.push(...accepted);
      this.events.live?.(current.stroke.stroke_id, current.all);
      this.events.captured?.(current.stroke.stroke_id, accepted.length);
    }
    if (accepted.length < points.length) {
      // Backpressure: interrupt explicitly rather than accept points past the budget.
      this.paused = true;
      this.end("interrupted");
      return "interrupted";
    }
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.cut(null);
    }, FLUSH_INTERVAL_MS);
    if (this.unsavedPoints() >= this.limits.softPoints) this.emit();
    return "ok";
  }

  predicted(points: InkPoint[]): void {
    this.events.predicted?.(points);
  }

  end(state: "completed" | "interrupted"): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.cut(state);
    this.current = null;
  }

  /** The stroke currently being captured, if any. */
  get activeStroke(): string | null {
    return this.current?.stroke.stroke_id ?? null;
  }

  /** Resolves once the queue is empty, or once saving has failed and needs the user. */
  idle(): Promise<void> {
    if (this.queue.length === 0 || this.state === "failed") return Promise.resolve();
    return new Promise((resolve) => this.waiters.push(resolve));
  }

  status(): SaveStatus {
    const unsavedPoints = this.unsavedPoints();
    return {
      state: this.state,
      unsavedPoints,
      unsavedStrokes: this.pendingIds().size,
      attempts: this.attempts,
      capturePaused: this.paused,
      nearLimit: unsavedPoints >= this.limits.softPoints,
      lastError: this.lastError,
    };
  }

  /** Explicit user Retry, or the store became available: a fresh retry budget. */
  retry(): void {
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.attempts = 0;
    if (this.state === "failed" || this.state === "retrying") this.state = "saving";
    this.kick();
  }

  /** Stroke ids with points or a seal not yet durable (excluded from recovery sweeps). */
  pendingIds(): Set<string> {
    const ids = new Set(this.queue.map((w) => w.stroke.stroke_id));
    if (this.current) ids.add(this.current.stroke.stroke_id);
    return ids;
  }

  /** Confirmed points of a stroke not yet durable, in order, for rendering unsaved ink. */
  pendingPoints(strokeId: string): InkPoint[] {
    const queued = this.queue.flatMap((w) =>
      w.kind === "append" && w.stroke.stroke_id === strokeId ? w.points : [],
    );
    return this.current?.stroke.stroke_id === strokeId
      ? [...queued, ...this.current.buffer]
      : queued;
  }

  pendingStroke(strokeId: string): NewStroke | null {
    if (this.current?.stroke.stroke_id === strokeId) return this.current.stroke;
    return this.queue.find((w) => w.stroke.stroke_id === strokeId)?.stroke ?? null;
  }

  /** Everything not yet durable, for the Export action. */
  unsaved(): UnsavedStroke[] {
    const out = new Map<string, UnsavedStroke>();
    const entry = (stroke: NewStroke): UnsavedStroke => {
      let found = out.get(stroke.stroke_id);
      if (!found) {
        found = { stroke, terminal: null, chunks: [] };
        out.set(stroke.stroke_id, found);
      }
      return found;
    };
    for (const w of this.queue) {
      const e = entry(w.stroke);
      if (w.kind === "append") e.chunks.push({ index: w.index, id: w.id, points: w.points });
      if (w.terminal !== null) e.terminal = w.terminal;
    }
    if (this.current && this.current.buffer.length > 0) {
      entry(this.current.stroke).chunks.push({
        index: this.current.nextIndex,
        id: "(not yet cut)",
        points: [...this.current.buffer],
      });
    }
    return [...out.values()];
  }

  private unsavedPoints(): number {
    let n = this.current?.buffer.length ?? 0;
    for (const w of this.queue) if (w.kind === "append") n += w.points.length;
    return n;
  }

  private cut(terminal: TerminalState | null): void {
    const current = this.current;
    if (!current) return;
    const points = current.buffer.splice(0);
    if (points.length === 0 && terminal === null) return;
    if (points.length > 0) {
      this.queue.push({
        kind: "append",
        stroke: current.stroke,
        index: current.nextIndex++,
        id: newId(),
        points,
        digest: null,
        terminal,
        capturedAt: current.firstBufferedAt,
        cutAt: this.clock(),
      });
    } else if (terminal !== null && current.nextIndex > 0) {
      // Nothing new to persist: seal the head only.
      this.queue.push({ kind: "seal", stroke: current.stroke, terminal });
    }
    if (this.state === "saved") this.state = "saving";
    this.emit();
    this.kick();
  }

  private kick(): void {
    if (this.draining || this.state === "failed" || this.retryTimer !== null) return;
    void this.drain();
  }

  private async drain(): Promise<void> {
    this.draining = true;
    try {
      for (let head = this.queue[0]; head; head = this.queue[0]) {
        try {
          await this.write(head);
        } catch (error) {
          this.attempts++;
          this.lastError = describe(error);
          if (PERMANENT.some((kind) => error instanceof kind)) {
            this.fail(error);
          } else if (this.attempts >= this.limits.maxAttempts) {
            this.fail(new SaveFailedError(this.attempts, this.lastError));
          } else {
            this.state = "retrying";
            const delay = Math.min(
              this.limits.baseDelayMs * 2 ** (this.attempts - 1),
              this.limits.maxDelayMs,
            );
            this.retryTimer = setTimeout(() => {
              this.retryTimer = null;
              this.kick();
            }, delay);
            this.emit();
          }
          return;
        }
        this.queue.shift();
        if (head.kind === "append") {
          this.flushes.push({
            stroke_id: head.stroke.stroke_id,
            index: head.index,
            points: head.points.length,
            captured_at: head.capturedAt,
            cut_at: head.cutAt,
            committed_at: this.clock(),
            attempts: this.attempts + 1,
          });
        }
        this.attempts = 0;
        this.lastError = null;
        if (this.paused && this.unsavedPoints() < this.limits.softPoints) this.paused = false;
        this.events.committed?.(head.stroke.stroke_id);
      }
      this.state = "saved";
      this.emit();
      this.release();
    } finally {
      this.draining = false;
    }
  }

  private async write(w: Write): Promise<void> {
    if (w.kind === "seal") {
      await this.store.seal(w.stroke.stroke_id, w.terminal);
      return;
    }
    w.digest ??= await chunkDigest(w.points);
    await this.store.append(
      w.stroke,
      {
        stroke_id: w.stroke.stroke_id,
        index: w.index,
        id: w.id,
        points: w.points,
        digest: w.digest,
      },
      w.terminal,
    );
  }

  /** Stops automatic retries; the queue (all unsaved ink) is kept for Retry and Export. */
  private fail(error: unknown): void {
    this.state = "failed";
    this.emit();
    this.events.error(error);
    this.release();
  }

  private release(): void {
    const waiters = this.waiters;
    this.waiters = [];
    for (const w of waiters) w();
  }

  private emit(): void {
    this.events.status?.(this.status());
  }
}
