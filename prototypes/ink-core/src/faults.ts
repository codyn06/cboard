import type { ChunkStore, NewStroke } from "@cboard/ink";
import type { StoredChunk, StoredStroke, TerminalState } from "@cboard/ink";

/**
 * Test/dev only (apps wire it behind `import.meta.env.DEV` and `?test=1`): wraps a store and
 * injects failures. Quota exhaustion and blocked upgrades are exercised for real instead.
 */
export interface FaultPlan {
  /** Next n appends reject before writing. */
  failAppends: number;
  /** Next n seals reject before writing. */
  failSeals: number;
  /** Next n appends write, then reject: the caller cannot tell the write landed. */
  ambiguousAppends: number;
}

export class FaultyChunkStore implements ChunkStore {
  readonly plan: FaultPlan = { failAppends: 0, failSeals: 0, ambiguousAppends: 0 };
  /** Every injected failure, for assertions. */
  readonly injected: string[] = [];

  constructor(private readonly inner: ChunkStore) {}

  async append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null) {
    if (this.plan.failAppends > 0) {
      this.plan.failAppends--;
      throw this.fault(`append ${String(chunk.index)}`, "UnknownError");
    }
    await this.inner.append(stroke, chunk, terminal);
    if (this.plan.ambiguousAppends > 0) {
      this.plan.ambiguousAppends--;
      throw this.fault(`ambiguous append ${String(chunk.index)}`, "AbortError");
    }
  }

  async seal(strokeId: string, terminal: TerminalState): Promise<void> {
    if (this.plan.failSeals > 0) {
      this.plan.failSeals--;
      throw this.fault(`seal ${terminal}`, "UnknownError");
    }
    await this.inner.seal(strokeId, terminal);
  }

  recover(exclude?: ReadonlySet<string>): Promise<string[]> {
    return this.inner.recover(exclude);
  }

  strokes(): Promise<StoredStroke[]> {
    return this.inner.strokes();
  }

  stroke(strokeId: string): Promise<StoredStroke | null> {
    return this.inner.stroke(strokeId);
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return this.inner.chunks(strokeId);
  }

  private fault(what: string, name: string): DOMException {
    this.injected.push(what);
    return new DOMException(`injected fault: ${what}`, name);
  }
}
