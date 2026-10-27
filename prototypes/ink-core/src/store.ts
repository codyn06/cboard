import { pressureReported } from "@cboard/contracts";
import type {
  InkPoint,
  PointerKind,
  StoredChunk,
  StoredStroke,
  StrokeHead,
  TerminalState,
} from "./types.js";

/** Later chunks after sealing are rejected (contracts: ink prototype). */
export class StrokeSealedError extends Error {
  constructor(strokeId: string) {
    super(`stroke ${strokeId} is sealed`);
    this.name = "StrokeSealedError";
  }
}

export class ChunkOrderError extends Error {
  constructor(strokeId: string, expected: number, got: number) {
    super(`stroke ${strokeId} expects chunk ${String(expected)}, got ${String(got)}`);
    this.name = "ChunkOrderError";
  }
}

export interface NewStroke {
  stroke_id: string;
  pointer_type: PointerKind;
  coordinate_space: string;
}

/**
 * Local original-ink persistence. Chunks are append-only; only the head (chunk count,
 * end state, pressure flag) changes. Nothing rewrites stored points (INV-2).
 */
export interface ChunkStore {
  /** Appends one chunk; the first chunk creates the head. Optionally seals in the same write. */
  append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null): Promise<void>;
  seal(strokeId: string, terminal: TerminalState): Promise<void>;
  /** Crash recovery: seals every open stroke `interrupted` without touching its points. */
  recover(): Promise<string[]>;
  strokes(): Promise<StoredStroke[]>;
  chunks(strokeId: string): Promise<StoredChunk[]>;
}

/** Shared head transition rules for both store implementations. */
function nextHead(
  head: StrokeHead | undefined,
  stroke: NewStroke,
  chunk: StoredChunk,
  terminal: TerminalState | null,
  allPoints: () => readonly InkPoint[],
): StrokeHead {
  if (head && head.end_state !== "open") throw new StrokeSealedError(stroke.stroke_id);
  const expected = head?.chunk_count ?? 0;
  if (chunk.index !== expected) throw new ChunkOrderError(stroke.stroke_id, expected, chunk.index);
  const base: StrokeHead = head ?? {
    ...stroke,
    chunk_count: 0,
    end_state: "open",
    pressure_reported: null,
  };
  return sealed({ ...base, chunk_count: expected + 1 }, terminal, allPoints);
}

function sealed(
  head: StrokeHead,
  terminal: TerminalState | null,
  allPoints: () => readonly InkPoint[],
): StrokeHead {
  if (terminal === null) return head;
  return {
    ...head,
    end_state: terminal,
    pressure_reported: pressureReported(head.pointer_type, allPoints()),
  };
}

/**
 * Seals each open stroke; one already sealed elsewhere (another tab, a double mount) is
 * skipped rather than aborting recovery. Multi-tab capture is out of Phase 0 scope.
 */
async function recoverEach(open: string[], seal: (id: string) => Promise<void>): Promise<string[]> {
  const sealed: string[] = [];
  for (const id of open) {
    try {
      await seal(id);
      sealed.push(id);
    } catch (error) {
      if (!(error instanceof StrokeSealedError)) throw error;
    }
  }
  return sealed;
}

function freeze<T>(value: T): T {
  if (typeof value === "object" && value !== null) {
    for (const inner of Object.values(value)) freeze(inner);
    Object.freeze(value);
  }
  return value;
}

/** In-memory store for unit tests and environments without IndexedDB. */
export class MemoryChunkStore implements ChunkStore {
  private readonly heads = new Map<string, StrokeHead>();
  private readonly chunkMap = new Map<string, StoredChunk[]>();

  append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null): Promise<void> {
    try {
      const existing = this.chunkMap.get(stroke.stroke_id) ?? [];
      const copy = freeze(structuredClone(chunk));
      const head = nextHead(this.heads.get(stroke.stroke_id), stroke, copy, terminal, () =>
        [...existing, copy].flatMap((c) => c.points),
      );
      this.chunkMap.set(stroke.stroke_id, [...existing, copy]);
      this.heads.set(stroke.stroke_id, head);
      return Promise.resolve();
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  seal(strokeId: string, terminal: TerminalState): Promise<void> {
    const head = this.heads.get(strokeId);
    if (!head) return Promise.reject(new Error(`no stroke ${strokeId}`));
    if (head.end_state !== "open") return Promise.reject(new StrokeSealedError(strokeId));
    this.heads.set(
      strokeId,
      sealed(head, terminal, () => (this.chunkMap.get(strokeId) ?? []).flatMap((c) => c.points)),
    );
    return Promise.resolve();
  }

  recover(): Promise<string[]> {
    return recoverEach(
      [...this.heads.values()].filter((h) => h.end_state === "open").map((h) => h.stroke_id),
      (id) => this.seal(id, "interrupted"),
    );
  }

  strokes(): Promise<StoredStroke[]> {
    return Promise.resolve(
      [...this.heads.values()].map((head) => ({
        head: { ...head },
        points: (this.chunkMap.get(head.stroke_id) ?? []).flatMap((c) => c.points),
      })),
    );
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return Promise.resolve([...(this.chunkMap.get(strokeId) ?? [])]);
  }
}

const HEADS = "heads";
const CHUNKS = "chunks";

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => {
      resolve(req.result);
    };
    req.onerror = () => {
      reject(req.error ?? new Error("IndexedDB request failed"));
    };
  });
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => {
      resolve();
    };
    tx.onerror = () => {
      reject(tx.error ?? new Error("IndexedDB transaction failed"));
    };
    tx.onabort = () => {
      reject(tx.error ?? new Error("IndexedDB transaction aborted"));
    };
  });
}

/**
 * IndexedDB store, isolated from product tables. Chunks are written with `add`, so an
 * existing (stroke, index) can never be overwritten; head and chunk change atomically.
 */
export class IdbChunkStore implements ChunkStore {
  private constructor(private readonly db: IDBDatabase) {}

  static async open(name = "cboard-ink-prototype"): Promise<IdbChunkStore> {
    const open = indexedDB.open(name, 1);
    open.onupgradeneeded = () => {
      open.result.createObjectStore(HEADS, { keyPath: "stroke_id" });
      open.result.createObjectStore(CHUNKS, { keyPath: ["stroke_id", "index"] });
    };
    return new IdbChunkStore(await request(open));
  }

  close(): void {
    this.db.close();
  }

  async append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null) {
    const tx = this.db.transaction([HEADS, CHUNKS], "readwrite");
    const finished = done(tx);
    try {
      const head = (await request(tx.objectStore(HEADS).get(stroke.stroke_id))) as
        StrokeHead | undefined;
      const earlier =
        terminal === null ? [] : await this.chunksIn(tx.objectStore(CHUNKS), stroke.stroke_id);
      const next = nextHead(head, stroke, chunk, terminal, () =>
        [...earlier, chunk].flatMap((c) => c.points),
      );
      await request(tx.objectStore(CHUNKS).add(chunk));
      await request(tx.objectStore(HEADS).put(next));
    } catch (error) {
      tx.abort();
      await finished.catch(() => undefined);
      throw error;
    }
    await finished;
  }

  async seal(strokeId: string, terminal: TerminalState): Promise<void> {
    const tx = this.db.transaction([HEADS, CHUNKS], "readwrite");
    const finished = done(tx);
    try {
      const head = (await request(tx.objectStore(HEADS).get(strokeId))) as StrokeHead | undefined;
      if (!head) throw new Error(`no stroke ${strokeId}`);
      if (head.end_state !== "open") throw new StrokeSealedError(strokeId);
      const chunks = await this.chunksIn(tx.objectStore(CHUNKS), strokeId);
      await request(
        tx.objectStore(HEADS).put(sealed(head, terminal, () => chunks.flatMap((c) => c.points))),
      );
    } catch (error) {
      tx.abort();
      await finished.catch(() => undefined);
      throw error;
    }
    await finished;
  }

  async recover(): Promise<string[]> {
    const heads = await this.heads();
    return recoverEach(
      heads.filter((h) => h.end_state === "open").map((h) => h.stroke_id),
      (id) => this.seal(id, "interrupted"),
    );
  }

  async strokes(): Promise<StoredStroke[]> {
    const tx = this.db.transaction([HEADS, CHUNKS], "readonly");
    const heads = (await request(tx.objectStore(HEADS).getAll())) as StrokeHead[];
    const out: StoredStroke[] = [];
    for (const head of heads) {
      const chunks = await this.chunksIn(tx.objectStore(CHUNKS), head.stroke_id);
      out.push({ head, points: chunks.flatMap((c) => c.points) });
    }
    return out;
  }

  async chunks(strokeId: string): Promise<StoredChunk[]> {
    const tx = this.db.transaction(CHUNKS, "readonly");
    return this.chunksIn(tx.objectStore(CHUNKS), strokeId);
  }

  private async heads(): Promise<StrokeHead[]> {
    const tx = this.db.transaction(HEADS, "readonly");
    return (await request(tx.objectStore(HEADS).getAll())) as StrokeHead[];
  }

  private async chunksIn(store: IDBObjectStore, strokeId: string): Promise<StoredChunk[]> {
    const range = IDBKeyRange.bound([strokeId, 0], [strokeId, Number.MAX_SAFE_INTEGER]);
    return (await request(store.getAll(range))) as StoredChunk[];
  }
}
