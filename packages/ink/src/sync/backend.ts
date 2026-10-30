/**
 * Transactional key-value backend under the ink journal. All journal logic is written once
 * against this interface; `MemoryBackend` serves unit tests and non-browser hosts, and
 * `IdbBackend` is the browser implementation.
 *
 * A transaction callback must await only operations on its own `tx`: IndexedDB commits a
 * transaction as soon as nothing is pending, so digests and other async work happen before.
 */

export type StoreName = "heads" | "chunks" | "outbox" | "seals" | "sync";

export const STORE_NAMES: readonly StoreName[] = ["heads", "chunks", "outbox", "seals", "sync"];

/** Stores keyed by [stroke_id, index]; every other store is keyed by stroke_id. */
const COMPOUND: ReadonlySet<StoreName> = new Set<StoreName>(["chunks", "outbox"]);

export type JournalKey = string | readonly [string, number];

export interface JournalTx {
  get<T>(store: StoreName, key: JournalKey): Promise<T | undefined>;
  /** Fails when the key already exists, so original ink can never be overwritten (INV-2). */
  add(store: StoreName, value: object): Promise<void>;
  put(store: StoreName, value: object): Promise<void>;
  /** Records of a compound-keyed store for one stroke, ordered by index. */
  byStroke<T>(store: StoreName, strokeId: string): Promise<T[]>;
  all<T>(store: StoreName): Promise<T[]>;
}

export interface JournalBackend {
  /** All writes of `fn` commit together, or none do (`fn` throwing aborts the transaction). */
  run<T>(
    stores: readonly StoreName[],
    mode: "r" | "rw",
    fn: (tx: JournalTx) => Promise<T>,
  ): Promise<T>;
}

function keyOf(store: StoreName, value: object): JournalKey {
  const v = value as { stroke_id: string; index: number };
  return COMPOUND.has(store) ? [v.stroke_id, v.index] : v.stroke_id;
}

const flat = (key: JournalKey): string =>
  typeof key === "string" ? key : `${key[0]}\u0000${String(key[1]).padStart(12, "0")}`;

export class JournalConflictError extends Error {
  constructor(store: string, key: string) {
    super(`${store} already has ${key}`);
    this.name = "JournalConflictError";
  }
}

type Table = Map<string, object>;

export class MemoryBackend implements JournalBackend {
  private readonly tables = new Map<StoreName, Table>(STORE_NAMES.map((n) => [n, new Map()]));
  private tail: Promise<unknown> = Promise.resolve();

  run<T>(
    stores: readonly StoreName[],
    mode: "r" | "rw",
    fn: (tx: JournalTx) => Promise<T>,
  ): Promise<T> {
    const result = this.tail.then(() => this.execute(stores, mode, fn));
    this.tail = result.catch(() => undefined);
    return result;
  }

  private async execute<T>(
    stores: readonly StoreName[],
    mode: "r" | "rw",
    fn: (tx: JournalTx) => Promise<T>,
  ): Promise<T> {
    const staged = new Map<StoreName, Table>();
    const allowed = new Set(stores);
    const table = (store: StoreName): Table => {
      if (!allowed.has(store)) throw new Error(`store ${store} is outside the transaction scope`);
      return this.tables.get(store) ?? new Map<string, object>();
    };
    const stage = (store: StoreName): Table => {
      if (mode === "r") throw new Error("read-only transaction");
      let t = staged.get(store);
      if (!t) {
        t = new Map();
        staged.set(store, t);
      }
      return t;
    };
    const read = (store: StoreName, key: string): object | undefined =>
      staged.get(store)?.get(key) ?? table(store).get(key);
    const merged = (store: StoreName): Table => {
      const out = new Map(table(store));
      for (const [k, v] of staged.get(store) ?? []) out.set(k, v);
      return out;
    };
    const tx: JournalTx = {
      get: <V>(store: StoreName, key: JournalKey) => {
        const found = read(store, flat(key));
        return Promise.resolve(found === undefined ? undefined : (structuredClone(found) as V));
      },
      add: (store, value) => {
        const key = flat(keyOf(store, value));
        if (read(store, key) !== undefined) {
          return Promise.reject(new JournalConflictError(store, key));
        }
        stage(store).set(key, structuredClone(value));
        return Promise.resolve();
      },
      put: (store, value) => {
        stage(store).set(flat(keyOf(store, value)), structuredClone(value));
        return Promise.resolve();
      },
      byStroke: <V>(store: StoreName, strokeId: string) => {
        const prefix = `${strokeId}\u0000`;
        const rows = [...merged(store)]
          .filter(([k]) => k.startsWith(prefix))
          .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
          .map(([, v]) => structuredClone(v) as V);
        return Promise.resolve(rows);
      },
      all: <V>(store: StoreName) =>
        Promise.resolve([...merged(store).values()].map((v) => structuredClone(v) as V)),
    };
    const value = await fn(tx);
    for (const [store, writes] of staged) {
      const target = this.tables.get(store);
      if (!target) continue;
      for (const [k, v] of writes) target.set(k, v);
    }
    return value;
  }
}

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

function finish(tx: IDBTransaction): Promise<void> {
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

export const INK_JOURNAL_DB_NAME = "cboard-ink";
export const INK_JOURNAL_DB_VERSION = 1;

export class IdbBackend implements JournalBackend {
  private constructor(private readonly db: IDBDatabase) {}

  /** `factory` defaults to the global `indexedDB`; tests pass an in-repo double. */
  static async open(
    name = INK_JOURNAL_DB_NAME,
    factory: IDBFactory = globalThis.indexedDB,
  ): Promise<IdbBackend> {
    const open = factory.open(name, INK_JOURNAL_DB_VERSION);
    open.onupgradeneeded = () => {
      const db = open.result;
      for (const store of STORE_NAMES) {
        if (db.objectStoreNames.contains(store)) continue;
        db.createObjectStore(store, {
          keyPath: COMPOUND.has(store) ? ["stroke_id", "index"] : "stroke_id",
        });
      }
    };
    const db = await request(open);
    db.onversionchange = () => {
      db.close();
    };
    return new IdbBackend(db);
  }

  close(): void {
    this.db.close();
  }

  async run<T>(
    stores: readonly StoreName[],
    mode: "r" | "rw",
    fn: (tx: JournalTx) => Promise<T>,
  ): Promise<T> {
    const tx = this.db.transaction([...stores], mode === "rw" ? "readwrite" : "readonly");
    const finished = finish(tx);
    let value: T;
    try {
      value = await fn(wrap(tx));
    } catch (error) {
      try {
        tx.abort();
      } catch {
        // A failed request already aborted the transaction; the original error is rethrown below.
      }
      await finished.catch(() => undefined);
      throw error;
    }
    await finished;
    return value;
  }
}

function wrap(tx: IDBTransaction): JournalTx {
  return {
    get: async <V>(store: StoreName, key: JournalKey) =>
      (await request(tx.objectStore(store).get(key as IDBValidKey))) as V | undefined,
    add: async (store, value) => {
      await request(tx.objectStore(store).add(value));
    },
    put: async (store, value) => {
      await request(tx.objectStore(store).put(value));
    },
    byStroke: async <V>(store: StoreName, strokeId: string) =>
      (await request(
        tx
          .objectStore(store)
          .getAll(IDBKeyRange.bound([strokeId, 0], [strokeId, Number.MAX_SAFE_INTEGER])),
      )) as V[],
    all: async <V>(store: StoreName) => (await request(tx.objectStore(store).getAll())) as V[],
  };
}

/**
 * Test double for crash windows: `crashBeforeCommit` aborts the next read-write transaction
 * after its callback ran (nothing persists); `crashAfterCommit` lets it commit, then reports
 * failure to the caller (the write landed but the caller cannot tell).
 */
export class FaultyBackend implements JournalBackend {
  crashBeforeCommit = 0;
  crashAfterCommit = 0;

  constructor(private readonly inner: JournalBackend) {}

  async run<T>(
    stores: readonly StoreName[],
    mode: "r" | "rw",
    fn: (tx: JournalTx) => Promise<T>,
  ): Promise<T> {
    const value = await this.inner.run(stores, mode, async (tx) => {
      const result = await fn(tx);
      if (mode === "rw" && this.crashBeforeCommit > 0) {
        this.crashBeforeCommit--;
        throw new Error("injected crash before commit");
      }
      return result;
    });
    if (mode === "rw" && this.crashAfterCommit > 0) {
      this.crashAfterCommit--;
      throw new Error("injected crash after commit");
    }
    return value;
  }
}
