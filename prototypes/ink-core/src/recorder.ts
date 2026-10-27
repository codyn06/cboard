import { newId } from "@cboard/contracts";
import type { CaptureSink } from "./capture.js";
import { chunkDigest } from "./digest.js";
import type { ChunkStore, NewStroke } from "./store.js";
import type { InkPoint, PointerKind, TerminalState } from "./types.js";

/** Contract bound: confirmed points reach local storage at most 100 ms apart. */
export const MAX_FLUSH_GAP_MS = 100;
/** Flush period, leaving headroom under the bound for the IndexedDB write itself. */
export const FLUSH_INTERVAL_MS = 50;

export interface FlushRecord {
  stroke_id: string;
  index: number;
  points: number;
  /** When the chunk's first point was captured, cut from the buffer, and committed. */
  captured_at: number;
  cut_at: number;
  committed_at: number;
}

export interface RecorderEvents {
  /** Transient prediction for the overlay; never stored. */
  predicted?(points: InkPoint[]): void;
  /** Confirmed points of the stroke in progress, for live drawing. */
  live?(strokeId: string, points: readonly InkPoint[]): void;
  /** A chunk or seal committed; the adapter re-renders from the store. */
  committed?(strokeId: string): void;
  error(error: unknown): void;
}

interface Current {
  stroke: NewStroke;
  nextIndex: number;
  buffer: InkPoint[];
  firstBufferedAt: number;
  all: InkPoint[];
}

/**
 * Bridges capture to the chunk store. Confirmed points are buffered and flushed every
 * FLUSH_INTERVAL_MS; writes are serialized so chunk indexes stay contiguous.
 */
export class StrokeRecorder implements CaptureSink {
  readonly flushes: FlushRecord[] = [];
  private current: Current | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private writes: Promise<void> = Promise.resolve();
  /** Strokes whose write failed: later chunks are not attempted (indexes would be wrong). */
  private readonly failed = new Set<string>();

  constructor(
    private readonly store: ChunkStore,
    private readonly events: RecorderEvents,
    private readonly coordinateSpace = "board",
    private readonly clock: () => number = () => performance.now(),
  ) {}

  begin(pointer: PointerKind): void {
    this.current = {
      stroke: { stroke_id: newId(), pointer_type: pointer, coordinate_space: this.coordinateSpace },
      nextIndex: 0,
      buffer: [],
      firstBufferedAt: 0,
      all: [],
    };
  }

  points(points: InkPoint[]): void {
    const current = this.current;
    if (!current || points.length === 0) return;
    if (current.buffer.length === 0) current.firstBufferedAt = this.clock();
    current.buffer.push(...points);
    current.all.push(...points);
    this.events.live?.(current.stroke.stroke_id, current.all);
    this.timer ??= setTimeout(() => {
      this.timer = null;
      this.flush(null);
    }, FLUSH_INTERVAL_MS);
  }

  predicted(points: InkPoint[]): void {
    this.events.predicted?.(points);
  }

  end(state: "completed" | "interrupted"): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.flush(state);
    this.current = null;
  }

  /** Resolves once every queued write has committed. */
  idle(): Promise<void> {
    return this.writes;
  }

  private flush(terminal: TerminalState | null): void {
    const current = this.current;
    if (!current) return;
    const points = current.buffer.splice(0);
    const stroke = current.stroke;
    const capturedAt = current.firstBufferedAt;
    const cutAt = this.clock();
    if (points.length === 0 && terminal === null) return;
    const index = points.length > 0 ? current.nextIndex++ : -1;
    this.writes = this.writes
      .then(async () => {
        if (this.failed.has(stroke.stroke_id)) return;
        if (index < 0) {
          // Nothing new to persist: seal the head only (terminal is non-null here).
          if (terminal !== null && current.nextIndex > 0) {
            await this.store.seal(stroke.stroke_id, terminal);
          }
        } else {
          const chunk = {
            stroke_id: stroke.stroke_id,
            index,
            id: newId(),
            points,
            digest: await chunkDigest(points),
          };
          await this.store.append(stroke, chunk, terminal);
          this.flushes.push({
            stroke_id: stroke.stroke_id,
            index,
            points: points.length,
            captured_at: capturedAt,
            cut_at: cutAt,
            committed_at: this.clock(),
          });
        }
        this.events.committed?.(stroke.stroke_id);
      })
      .catch((error: unknown) => {
        // Surfaced to the user; the stroke keeps what already committed (prototype limit).
        this.failed.add(stroke.stroke_id);
        this.events.error(error);
      });
  }
}
