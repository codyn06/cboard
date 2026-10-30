import { pressureReported } from "@cboard/contracts";
import type {
  InkPoint,
  PointerKind,
  StoredChunk,
  StoredStroke,
  StrokeHead,
  TerminalState,
} from "./types.js";

/** A new chunk after sealing is rejected (contracts: ink prototype). */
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

/** A retry that does not match what is already stored: never overwritten (INV-2). */
export class ChunkConflictError extends Error {
  constructor(strokeId: string, detail: string) {
    super(`stroke ${strokeId}: ${detail}`);
    this.name = "ChunkConflictError";
  }
}

/** A seal (or sealing append) whose terminal state differs from the stored one. */
export class TerminalConflictError extends Error {
  constructor(strokeId: string, stored: string, requested: string) {
    super(`stroke ${strokeId} is sealed ${stored}; ${requested} requested`);
    this.name = "TerminalConflictError";
  }
}

/** The local store is not open (blocked upgrade, versionchange, or still opening). */
export class StoreUnavailableError extends Error {
  constructor(state: string) {
    super(`ink store unavailable (${state})`);
    this.name = "StoreUnavailableError";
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
 *
 * `append` and `seal` are idempotent for identical retries: an append whose chunk is
 * already stored with the same id, digest and stroke metadata succeeds without writing,
 * and still applies a requested seal if the head is open. Anything else that differs is
 * a conflict, never an overwrite.
 */
export interface ChunkStore {
  /** Appends one chunk; the first chunk creates the head. Optionally seals in the same write. */
  append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null): Promise<void>;
  seal(strokeId: string, terminal: TerminalState): Promise<void>;
  /**
   * Crash recovery: seals every open stroke `interrupted` without touching its points.
   * Strokes in `exclude` (this session's own pending strokes) are left open.
   */
  recover(exclude?: ReadonlySet<string>): Promise<string[]>;
  strokes(): Promise<StoredStroke[]>;
  /** One stroke, for incremental refresh after a commit; null if it has no head yet. */
  stroke(strokeId: string): Promise<StoredStroke | null>;
  chunks(strokeId: string): Promise<StoredChunk[]>;
}

/** What one append must do, decided from the stored head and chunk (shared by both stores). */
export interface AppendPlan {
  writeChunk: boolean;
  /** The head to write, or null when the stored head already matches. */
  head: StrokeHead | null;
}

export function planAppend(
  head: StrokeHead | undefined,
  existing: StoredChunk | undefined,
  stroke: NewStroke,
  chunk: StoredChunk,
  terminal: TerminalState | null,
  allPoints: () => readonly InkPoint[],
): AppendPlan {
  const id = stroke.stroke_id;
  if (
    head &&
    (head.pointer_type !== stroke.pointer_type || head.coordinate_space !== stroke.coordinate_space)
  ) {
    throw new ChunkConflictError(id, "stroke metadata differs from the stored head");
  }
  if (existing) {
    if (existing.id !== chunk.id || existing.digest !== chunk.digest) {
      throw new ChunkConflictError(id, `chunk ${String(chunk.index)} is stored with other content`);
    }
    if (!head) throw new ChunkConflictError(id, "chunk stored without a head");
    // Identical retry of a write that already landed (ambiguous completion).
    if (terminal === null || head.end_state === terminal) return { writeChunk: false, head: null };
    if (head.end_state !== "open") throw new TerminalConflictError(id, head.end_state, terminal);
    // The chunk landed but the intended seal did not: apply it now, never skip it.
    if (chunk.index !== head.chunk_count - 1) {
      throw new ChunkConflictError(
        id,
        `seal retried on chunk ${String(chunk.index)}, not the last`,
      );
    }
    return { writeChunk: false, head: sealed(head, terminal, allPoints) };
  }
  if (head && head.end_state !== "open") throw new StrokeSealedError(id);
  const expected = head?.chunk_count ?? 0;
  if (chunk.index !== expected) throw new ChunkOrderError(id, expected, chunk.index);
  const base: StrokeHead = head ?? {
    ...stroke,
    chunk_count: 0,
    end_state: "open",
    pressure_reported: null,
  };
  return {
    writeChunk: true,
    head: sealed({ ...base, chunk_count: expected + 1 }, terminal, allPoints),
  };
}

/** Seal decision: null means the head already carries this terminal state (idempotent). */
export function planSeal(
  head: StrokeHead | undefined,
  strokeId: string,
  terminal: TerminalState,
  allPoints: () => readonly InkPoint[],
): StrokeHead | null {
  if (!head) throw new Error(`no stroke ${strokeId}`);
  if (head.end_state === terminal) return null;
  if (head.end_state !== "open")
    throw new TerminalConflictError(strokeId, head.end_state, terminal);
  return sealed(head, terminal, allPoints);
}

export function sealed(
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
 * Seals each open stroke; one sealed elsewhere in the meantime (another tab, a double
 * mount) is skipped rather than aborting recovery. Multi-tab capture is out of Phase 0 scope.
 */
async function recoverEach(open: string[], seal: (id: string) => Promise<void>): Promise<string[]> {
  const done: string[] = [];
  for (const id of open) {
    try {
      await seal(id);
      done.push(id);
    } catch (error) {
      if (!(error instanceof TerminalConflictError)) throw error;
    }
  }
  return done;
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
      const plan = planAppend(
        this.heads.get(stroke.stroke_id),
        existing[chunk.index],
        stroke,
        copy,
        terminal,
        () => [...existing, ...(existing[chunk.index] ? [] : [copy])].flatMap((c) => c.points),
      );
      if (plan.writeChunk) this.chunkMap.set(stroke.stroke_id, [...existing, copy]);
      if (plan.head) this.heads.set(stroke.stroke_id, plan.head);
      return Promise.resolve();
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  seal(strokeId: string, terminal: TerminalState): Promise<void> {
    try {
      const next = planSeal(this.heads.get(strokeId), strokeId, terminal, () =>
        (this.chunkMap.get(strokeId) ?? []).flatMap((c) => c.points),
      );
      if (next) this.heads.set(strokeId, next);
      return Promise.resolve();
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  recover(exclude: ReadonlySet<string> = new Set()): Promise<string[]> {
    return recoverEach(
      [...this.heads.values()]
        .filter((h) => h.end_state === "open" && !exclude.has(h.stroke_id))
        .map((h) => h.stroke_id),
      (id) => this.seal(id, "interrupted"),
    );
  }

  strokes(): Promise<StoredStroke[]> {
    return Promise.resolve(
      [...this.heads.keys()].map((id) => this.read(id)).filter((s) => s !== null),
    );
  }

  stroke(strokeId: string): Promise<StoredStroke | null> {
    return Promise.resolve(this.read(strokeId));
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return Promise.resolve([...(this.chunkMap.get(strokeId) ?? [])]);
  }

  private read(strokeId: string): StoredStroke | null {
    const head = this.heads.get(strokeId);
    if (!head) return null;
    return {
      head: { ...head },
      points: (this.chunkMap.get(strokeId) ?? []).flatMap((c) => c.points),
    };
  }
}

const HEADS = "heads";
const CHUNKS = "chunks";
/** Version 2 adds no stores; it exists so a stale v1 connection exercises a real blocked upgrade. */
export const INK_DB_VERSION = 2;
export const INK_DB_NAME = "cboard-ink-prototype";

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

export interface IdbOpenEvents {
  /** Another connection holds an older version open; the open keeps waiting. */
  blocked?(): void;
  /** Another connection wants a newer version: this connection has already closed itself. */
  versionchange?(): void;
}

/**
 * IndexedDB store, isolated from product tables. Chunks are written with `add`, so an
 * existing (stroke, index) can never be overwritten; head and chunk change atomically.
 */
export class IdbChunkStore implements ChunkStore {
  private constructor(private readonly db: IDBDatabase) {}

  /**
   * Opens (and upgrades) the database. A blocked upgrade is reported through `events.blocked`
   * and the returned promise still resolves when the blocking connection goes away, however
   * late. If a newer version already exists, it opens that version instead (VersionError).
   */
  static async open(
    name = INK_DB_NAME,
    events: IdbOpenEvents = {},
    version = INK_DB_VERSION,
  ): Promise<IdbChunkStore> {
    let db: IDBDatabase;
    try {
      db = await IdbChunkStore.openRequest(name, version, events);
    } catch (error) {
      if (!(error instanceof DOMException && error.name === "VersionError")) throw error;
      db = await IdbChunkStore.openRequest(name, undefined, events);
    }
    db.onversionchange = () => {
      // Never hold up another tab's upgrade: close, then let the owner reopen.
      db.close();
      events.versionchange?.();
    };
    return new IdbChunkStore(db);
  }

  private static openRequest(
    name: string,
    version: number | undefined,
    events: IdbOpenEvents,
  ): Promise<IDBDatabase> {
    const open = version === undefined ? indexedDB.open(name) : indexedDB.open(name, version);
    open.onupgradeneeded = () => {
      const db = open.result;
      if (!db.objectStoreNames.contains(HEADS))
        db.createObjectStore(HEADS, { keyPath: "stroke_id" });
      if (!db.objectStoreNames.contains(CHUNKS)) {
        db.createObjectStore(CHUNKS, { keyPath: ["stroke_id", "index"] });
      }
    };
    open.onblocked = () => {
      events.blocked?.();
    };
    return request(open);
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
      const existing = (await request(
        tx.objectStore(CHUNKS).get([stroke.stroke_id, chunk.index]),
      )) as StoredChunk | undefined;
      const earlier =
        terminal === null ? [] : await this.chunksIn(tx.objectStore(CHUNKS), stroke.stroke_id);
      const plan = planAppend(head, existing, stroke, chunk, terminal, () =>
        [...earlier, ...(existing ? [] : [chunk])].flatMap((c) => c.points),
      );
      if (plan.writeChunk) await request(tx.objectStore(CHUNKS).add(chunk));
      if (plan.head) await request(tx.objectStore(HEADS).put(plan.head));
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
      const chunks = await this.chunksIn(tx.objectStore(CHUNKS), strokeId);
      const next = planSeal(head, strokeId, terminal, () => chunks.flatMap((c) => c.points));
      if (next) await request(tx.objectStore(HEADS).put(next));
    } catch (error) {
      tx.abort();
      await finished.catch(() => undefined);
      throw error;
    }
    await finished;
  }

  async recover(exclude: ReadonlySet<string> = new Set()): Promise<string[]> {
    const tx = this.db.transaction(HEADS, "readonly");
    const heads = (await request(tx.objectStore(HEADS).getAll())) as StrokeHead[];
    return recoverEach(
      heads
        .filter((h) => h.end_state === "open" && !exclude.has(h.stroke_id))
        .map((h) => h.stroke_id),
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

  async stroke(strokeId: string): Promise<StoredStroke | null> {
    const tx = this.db.transaction([HEADS, CHUNKS], "readonly");
    const head = (await request(tx.objectStore(HEADS).get(strokeId))) as StrokeHead | undefined;
    if (!head) return null;
    const chunks = await this.chunksIn(tx.objectStore(CHUNKS), strokeId);
    return { head, points: chunks.flatMap((c) => c.points) };
  }

  async chunks(strokeId: string): Promise<StoredChunk[]> {
    const tx = this.db.transaction(CHUNKS, "readonly");
    return this.chunksIn(tx.objectStore(CHUNKS), strokeId);
  }

  private async chunksIn(store: IDBObjectStore, strokeId: string): Promise<StoredChunk[]> {
    const range = IDBKeyRange.bound([strokeId, 0], [strokeId, Number.MAX_SAFE_INTEGER]);
    return (await request(store.getAll(range))) as StoredChunk[];
  }
}

export type StoreState = "opening" | "blocked" | "open" | "reopening" | "closed";

export interface ManagedStoreEvents {
  /** Lifecycle changes, for the visible save status. */
  state(state: StoreState): void;
  /** The store (re)opened: pending writes can drain. `first` is the initial open. */
  available(first: boolean): void;
  error(error: unknown): void;
}

/**
 * Owns the IndexedDB connection lifecycle so capture never waits on it: calls fail fast with
 * StoreUnavailableError while the store is opening, blocked or reopening after a
 * versionchange, and `available` fires on (late) success. Recovery is the caller's job, at
 * first open only (correction 2d).
 */
export class ManagedIdbStore implements ChunkStore {
  private current: IdbChunkStore | null = null;
  private state: StoreState = "opening";
  private stopped = false;

  constructor(
    private readonly events: ManagedStoreEvents,
    private readonly name = INK_DB_NAME,
  ) {}

  get status(): StoreState {
    return this.state;
  }

  /** Starts the first open; resolves immediately (the connection arrives via `available`). */
  start(): void {
    this.connect(true);
  }

  close(): void {
    this.stopped = true;
    this.current?.close();
    this.current = null;
    this.set("closed");
  }

  append(stroke: NewStroke, chunk: StoredChunk, terminal: TerminalState | null): Promise<void> {
    return this.with((s) => s.append(stroke, chunk, terminal));
  }

  seal(strokeId: string, terminal: TerminalState): Promise<void> {
    return this.with((s) => s.seal(strokeId, terminal));
  }

  recover(exclude?: ReadonlySet<string>): Promise<string[]> {
    return this.with((s) => s.recover(exclude));
  }

  strokes(): Promise<StoredStroke[]> {
    return this.current ? this.current.strokes() : Promise.resolve([]);
  }

  stroke(strokeId: string): Promise<StoredStroke | null> {
    return this.current ? this.current.stroke(strokeId) : Promise.resolve(null);
  }

  chunks(strokeId: string): Promise<StoredChunk[]> {
    return this.with((s) => s.chunks(strokeId));
  }

  private with<T>(run: (store: IdbChunkStore) => Promise<T>): Promise<T> {
    if (!this.current) return Promise.reject(new StoreUnavailableError(this.state));
    return run(this.current);
  }

  private connect(first: boolean): void {
    this.set(first ? "opening" : "reopening");
    IdbChunkStore.open(this.name, {
      // Shown at once; the open keeps waiting and may still succeed much later.
      blocked: () => {
        if (!this.current && !this.stopped) this.set("blocked");
      },
      versionchange: () => {
        this.current = null;
        if (!this.stopped) this.connect(false);
      },
    }).then(
      (store) => {
        if (this.stopped) {
          // Late success after teardown: never leak the connection.
          store.close();
          return;
        }
        this.current = store;
        this.set("open");
        this.events.available(first);
      },
      (error: unknown) => {
        this.set("closed");
        this.events.error(error);
      },
    );
  }

  private set(state: StoreState): void {
    this.state = state;
    this.events.state(state);
  }
}
