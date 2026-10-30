/**
 * Minimal in-repo IndexedDB double for tests that run without a browser. It implements only
 * the subset `IdbBackend` uses: open/upgrade, object stores with a keyPath (string or array),
 * get/add/put/getAll(range), IDBKeyRange.bound, readwrite/readonly transactions with
 * all-or-nothing commit, abort, and auto-commit when no request is pending. Transactions run
 * one at a time. It is not a conformance implementation; real browser behavior is unverified.
 */

type Key = string | number | readonly Key[];

function compare(a: Key, b: Key): number {
  if (Array.isArray(a) && Array.isArray(b)) {
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i++) {
      const c = compare(a[i] as Key, b[i] as Key);
      if (c !== 0) return c;
    }
    return a.length - b.length;
  }
  if (typeof a === "number" && typeof b === "number") return a - b;
  return String(a) < String(b) ? -1 : String(a) > String(b) ? 1 : 0;
}

const encode = (key: Key): string => JSON.stringify(key);

export class FakeKeyRange {
  private constructor(
    readonly lower: Key,
    readonly upper: Key,
  ) {}
  static bound(lower: Key, upper: Key): FakeKeyRange {
    return new FakeKeyRange(lower, upper);
  }
  includes(key: Key): boolean {
    return compare(key, this.lower) >= 0 && compare(key, this.upper) <= 0;
  }
}

interface Row {
  key: Key;
  value: unknown;
}
interface StoreData {
  keyPath: string | string[];
  rows: Map<string, Row>;
}
type Stores = Map<string, StoreData>;

const cloneStores = (stores: Stores): Stores =>
  new Map(
    [...stores].map(([name, s]) => [
      name,
      { keyPath: s.keyPath, rows: new Map([...s.rows].map(([k, r]) => [k, { ...r }])) },
    ]),
  );

function extract(keyPath: string | string[], value: unknown): Key {
  const get = (path: string): Key => (value as Record<string, Key>)[path] as Key;
  return Array.isArray(keyPath) ? keyPath.map(get) : get(keyPath);
}

class FakeRequest {
  result: unknown;
  error: DOMException | null = null;
  onsuccess: (() => void) | null = null;
  onerror: (() => void) | null = null;
}

class FakeTransaction {
  oncomplete: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onabort: (() => void) | null = null;
  error: DOMException | null = null;
  private pending = 0;
  private finished = false;
  private work: Stores = new Map();
  private readonly started: Promise<void>;
  private release: () => void = () => undefined;

  constructor(
    private readonly db: FakeDatabase,
    private readonly names: readonly string[],
    private readonly mode: IDBTransactionMode,
  ) {
    const previous = db.tail;
    const done = new Promise<void>((resolve) => {
      this.release = resolve;
    });
    db.tail = done;
    this.started = previous.then(() => {
      this.work = cloneStores(db.stores);
    });
    void this.started.then(() => {
      this.maybeFinish();
    });
  }

  objectStore(name: string): FakeObjectStore {
    if (!this.names.includes(name)) throw new DOMException("not in scope", "NotFoundError");
    return new FakeObjectStore(this, name);
  }

  abort(error: DOMException | null = null): void {
    if (this.finished) throw new DOMException("transaction finished", "InvalidStateError");
    this.finished = true;
    this.error = error;
    this.release();
    setTimeout(() => this.onabort?.(), 0);
  }

  commit(): void {
    for (const name of this.names) {
      const staged = this.work.get(name);
      if (staged && this.mode === "readwrite") this.db.stores.set(name, staged);
    }
    this.finished = true;
    this.release();
    this.oncomplete?.();
  }

  data(name: string): StoreData {
    const found = this.work.get(name);
    if (!found) throw new DOMException(`no store ${name}`, "NotFoundError");
    return found;
  }

  private isFinished(): boolean {
    return this.finished;
  }

  get writable(): boolean {
    return this.mode === "readwrite";
  }

  request(op: () => unknown): FakeRequest {
    if (this.finished) throw new DOMException("transaction finished", "TransactionInactiveError");
    const req = new FakeRequest();
    this.pending++;
    void this.started.then(() => {
      queueMicrotask(() => {
        if (this.finished) return;
        try {
          req.result = op();
          this.pending--;
          req.onsuccess?.();
        } catch (error) {
          this.pending--;
          req.error =
            error instanceof DOMException ? error : new DOMException(String(error), "UnknownError");
          req.onerror?.();
          this.onerror?.();
          if (!this.isFinished()) this.abort(req.error);
          return;
        }
        this.maybeFinish();
      });
    });
    return req;
  }

  private maybeFinish(): void {
    setTimeout(() => {
      if (!this.finished && this.pending === 0) this.commit();
    }, 0);
  }
}

class FakeObjectStore {
  constructor(
    private readonly tx: FakeTransaction,
    private readonly name: string,
  ) {}

  get(key: Key): FakeRequest {
    return this.tx.request(() =>
      structuredClone(this.tx.data(this.name).rows.get(encode(key))?.value),
    );
  }

  add(value: unknown): FakeRequest {
    return this.write(value, false);
  }

  put(value: unknown): FakeRequest {
    return this.write(value, true);
  }

  getAll(range?: FakeKeyRange): FakeRequest {
    return this.tx.request(() =>
      [...this.tx.data(this.name).rows.values()]
        .filter((r) => range === undefined || range.includes(r.key))
        .sort((a, b) => compare(a.key, b.key))
        .map((r) => structuredClone(r.value)),
    );
  }

  private write(value: unknown, overwrite: boolean): FakeRequest {
    if (!this.tx.writable) throw new DOMException("read-only transaction", "ReadOnlyError");
    return this.tx.request(() => {
      const data = this.tx.data(this.name);
      const key = extract(data.keyPath, value);
      const id = encode(key);
      if (!overwrite && data.rows.has(id)) {
        throw new DOMException("key exists", "ConstraintError");
      }
      data.rows.set(id, { key, value: structuredClone(value) });
      return key;
    });
  }
}

class FakeDatabase {
  stores: Stores = new Map();
  tail: Promise<void> = Promise.resolve();
  version = 0;
  onversionchange: (() => void) | null = null;
  readonly objectStoreNames = {
    contains: (name: string): boolean => this.stores.has(name),
  };

  createObjectStore(name: string, options: { keyPath: string | string[] }): void {
    this.stores.set(name, { keyPath: options.keyPath, rows: new Map() });
  }

  transaction(names: string | string[], mode: IDBTransactionMode = "readonly"): FakeTransaction {
    return new FakeTransaction(this, Array.isArray(names) ? names : [names], mode);
  }

  close(): void {
    // Connections are not tracked; closing is a no-op for the double.
  }
}

class FakeOpenRequest extends FakeRequest {
  declare result: FakeDatabase | undefined;
  onupgradeneeded: (() => void) | null = null;
  onblocked: (() => void) | null = null;
}

/** An in-memory IDBFactory double. Databases survive across `open` calls on the same instance. */
export class FakeIndexedDb {
  private readonly databases = new Map<string, FakeDatabase>();

  open(name: string, version = 1): FakeOpenRequest {
    const req = new FakeOpenRequest();
    setTimeout(() => {
      let db = this.databases.get(name);
      const upgrading = db === undefined || db.version < version;
      if (!db) {
        db = new FakeDatabase();
        this.databases.set(name, db);
      }
      req.result = db;
      if (upgrading) {
        db.version = version;
        req.onupgradeneeded?.();
      }
      req.onsuccess?.();
    }, 0);
    return req;
  }

  /** This double as an IDBFactory for `IdbBackend.open`. */
  asFactory(): IDBFactory {
    return this as unknown as IDBFactory;
  }
}

/** Makes `IDBKeyRange.bound` available to `IdbBackend` under Node. Returns a restore function. */
export function installFakeKeyRange(): () => void {
  const g = globalThis as { IDBKeyRange?: unknown };
  const previous = g.IDBKeyRange;
  g.IDBKeyRange = FakeKeyRange;
  return () => {
    g.IDBKeyRange = previous;
  };
}
