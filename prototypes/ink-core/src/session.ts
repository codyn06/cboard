import {
  InputController,
  type CaptureCapabilities,
  type CaptureDiagnostics,
  type CaptureSink,
  type HandoverPointer,
  type InputMode,
  type StrokeInputStats,
  type ToCanvas,
} from "@cboard/ink";
import { CleanupSession, type CleanupLayers } from "./cleanup.js";
import { fixture, replayFixture, type ReplayOptions } from "./fixtures.js";
import { LiveOverlay, type ToScreen } from "./overlay.js";
import {
  DEFAULT_LIMITS,
  StrokeRecorder,
  type FlushRecord,
  type RecorderLimits,
  type SaveStatus,
  type UnsavedStroke,
} from "@cboard/ink";
import {
  ManagedIdbStore,
  ManagedJournalStore,
  type ChunkStore,
  type InkJournal,
  type StoreState,
} from "@cboard/ink";
import type { StoredChunk, StoredStroke } from "@cboard/ink";

/** What a framework adapter renders: stored original strokes plus their cleanup layers. */
export interface BoardView {
  /** Stored strokes, with not-yet-durable points appended; unsaved-only strokes included. */
  strokes: readonly StoredStroke[];
  layers(strokeId: string): CleanupLayers;
  /** Strokes with points not yet durable: drawn, and marked unsaved. */
  unsaved: ReadonlySet<string>;
  /** Strokes whose content changed since the last render; null means "everything". */
  changed: ReadonlySet<string> | null;
}

/** The only framework-specific part: render the view; never write ink back (INV-2). */
export interface FrameworkAdapter {
  readonly name: string;
  render(view: BoardView): void;
  /** Points as the framework holds them for a stroke's original layer, for fidelity checks. */
  renderedPoints(strokeId: string): readonly { x: number; y: number; pressure?: number }[] | null;
  /** Which layer the framework currently shows for a stroke. */
  renderedLayer(strokeId: string): "original" | "fitted" | "none";
}

export interface InkSessionOptions {
  store: ChunkStore;
  /** The drawing surface (see InputController); fixture replay dispatches on it. */
  surface: HTMLElement;
  /** Receives pointer capture; defaults to the surface. */
  captureTarget?: HTMLElement;
  overlayCanvas: HTMLCanvasElement;
  toCanvas: ToCanvas;
  toScreen: ToScreen;
  adapter: FrameworkAdapter;
  mode?: InputMode;
  ignore?: string;
  handover?: (pointers: readonly HandoverPointer[]) => void;
  limits?: RecorderLimits;
  /** Visible save status (UI). */
  onStatus?: (status: SessionStatus) => void;
  onStroke?: (stats: StrokeInputStats) => void;
  /** Points accepted into a stroke before they are durable (see `RecorderEvents.captured`). */
  captured?: (strokeId: string, accepted: number) => void;
  /** Every owned pointer event, for the input-to-frame proxy. */
  onInput?: (timeStamp: number) => void;
}

export interface SessionStatus extends SaveStatus {
  store: StoreState;
}

/** Commit-to-render cost of one refresh, for populated-board measurements. */
export interface RefreshTiming {
  mode: RefreshMode;
  strokes: number;
  read_ms: number;
  render_ms: number;
}

/** `full` re-reads every stroke per commit (checkpoint 3 behaviour), kept for before/after. */
export type RefreshMode = "incremental" | "full";

/** Hook exposed on `window.__ink` in dev builds so browser tests drive every prototype alike. */
export interface InkPrototypeHook {
  framework: string;
  capabilities: CaptureCapabilities;
  readonly recovered: readonly string[];
  /** Resolves once the store first opened and recovery ran. */
  ready(): Promise<void>;
  replay(name: string, options?: ReplayOptions): Promise<void>;
  idle(): Promise<void>;
  strokes(): Promise<StoredStroke[]>;
  chunks(strokeId: string): Promise<StoredChunk[]>;
  flushes(): readonly FlushRecord[];
  predictedDrawn(): number;
  errors(): readonly string[];
  recognize(strokeId: string): Promise<number>;
  applyCleanup(strokeId: string): Promise<void>;
  showOriginal(strokeId: string): Promise<void>;
  undo(): Promise<void>;
  layers(strokeId: string): CleanupLayers;
  renderedPoints(strokeId: string): readonly { x: number; y: number; pressure?: number }[] | null;
  renderedLayer(strokeId: string): "original" | "fitted" | "none";
  setMode(mode: InputMode): void;
  mode(): InputMode;
  inking(): boolean;
  diagnostics(): CaptureDiagnostics;
  status(): SessionStatus;
  retrySave(): void;
  exportUnsaved(): UnsavedStroke[];
  unsavedIds(): string[];
  refreshTimings(): readonly RefreshTiming[];
  setRefreshMode(mode: RefreshMode): void;
}

declare global {
  interface Window {
    __ink?: InkPrototypeHook;
  }
}

/** Longest the end-of-stroke render waits for the final write; unsaved ink stays on the overlay. */
const END_RENDER_WAIT_MS = 25;

/** Framework-independent ink session: input -> recorder -> store -> adapter render. */
export class InkSession {
  readonly cleanup = new CleanupSession();
  readonly errors: string[] = [];
  readonly controller: InputController;
  readonly recorder: StrokeRecorder;
  readonly refreshTimings: RefreshTiming[] = [];
  refreshMode: RefreshMode = "incremental";
  private readonly overlay: LiveOverlay;
  private readonly stored = new Map<string, StoredStroke>();
  private recovered: string[] = [];
  private refreshing: Promise<void> = Promise.resolve();
  private storeState: StoreState = "open";
  private readyResolve: () => void = () => undefined;
  private readonly readyPromise = new Promise<void>((resolve) => {
    this.readyResolve = resolve;
  });
  private lastStroke: string | null = null;
  private lastRenderedUnsaved = "";
  /** A stroke ended and its overlay is still up, waiting for `flushEndRender`. */
  private endRender = false;

  constructor(private readonly options: InkSessionOptions) {
    this.overlay = new LiveOverlay(options.overlayCanvas, options.toScreen);
    this.recorder = new StrokeRecorder(
      options.store,
      {
        predicted: (points) => {
          this.overlay.setPredicted(points);
        },
        live: (_id, points) => {
          this.overlay.setLive(points);
        },
        captured: (id, accepted) => {
          options.captured?.(id, accepted);
        },
        committed: (id) => {
          this.refreshStroke(id).catch((error: unknown) => {
            this.fail(error);
          });
        },
        status: () => {
          this.statusChanged();
        },
        error: (error) => {
          this.fail(error);
        },
      },
      "board",
      () => performance.now(),
      options.limits ?? DEFAULT_LIMITS,
    );
    const recorder = this.recorder;
    const sink: CaptureSink = {
      begin: (pointer) => {
        this.flushEndRender();
        const ok = recorder.begin(pointer);
        this.lastStroke = ok ? recorder.activeStroke : null;
        return ok;
      },
      points: (points) => recorder.points(points),
      predicted: (points) => {
        recorder.predicted(points);
      },
      end: (state) => {
        recorder.end(state);
        // Unsaved ink stays visible after pointerup (the overlay, then the adapter). Rendering
        // the whole board takes tens of ms on a dense board, so it waits for the final write
        // (bounded) instead of delaying that write's acknowledgement.
        this.endRender = true;
        void Promise.race([
          recorder.idle(),
          new Promise((r) => setTimeout(r, END_RENDER_WAIT_MS)),
        ]).then(() => {
          this.flushEndRender();
        });
      },
    };
    this.controller = new InputController({
      surface: options.surface,
      ...(options.captureTarget ? { captureTarget: options.captureTarget } : {}),
      toCanvas: options.toCanvas,
      sink,
      mode: options.mode ?? "draw",
      ...(options.ignore ? { ignore: options.ignore } : {}),
      ...(options.handover ? { handover: options.handover } : {}),
      onStroke: (stats) => {
        stats.strokeId = stats.endState === "refused" ? null : this.lastStroke;
        options.onStroke?.(stats);
      },
    });
    if (options.onInput) {
      const onInput = options.onInput;
      // Observes owned pointer events without claiming them (the controller does that).
      options.surface.ownerDocument.defaultView?.addEventListener(
        "pointermove",
        (e) => {
          if (this.controller.inking) onInput(e.timeStamp);
        },
        { capture: true },
      );
    }
  }

  /**
   * Opens an IndexedDB-backed session whose capture starts at once, even while the store is
   * blocked: writes queue and retry, and the first successful open runs recovery before
   * draining. `wrap` lets dev/test builds insert a fault-injecting store.
   */
  static withIdb(
    options: Omit<InkSessionOptions, "store">,
    wrap: (store: ChunkStore) => ChunkStore = (s) => s,
  ): { session: InkSession; store: ManagedIdbStore } {
    let session: InkSession | null = null;
    const store = new ManagedIdbStore({
      state: (state) => session?.storeStateChanged(state),
      available: (first) => {
        // storeAvailable reports its own failures through fail().
        void session?.storeAvailable(first);
      },
      error: (error) => session?.fail(error),
    });
    session = new InkSession({ ...options, store: wrap(store) });
    session.storeState = store.status;
    return { session, store };
  }

  /**
   * Opens a session whose strokes are journaled durably: every chunk is written with its
   * immutable retry envelope in one transaction (`InkJournal.append`, INV-2), so sync can
   * resume after a crash or reload. `open` creates the journal (for instance over
   * `IdbBackend`); capture starts at once and queues until it is open. `onJournal` receives
   * the open journal after first-open recovery, for the sync engine.
   */
  static withJournal(
    options: Omit<InkSessionOptions, "store" | "captured">,
    open: () => Promise<InkJournal>,
    onJournal?: (journal: InkJournal) => void,
  ): { session: InkSession; store: ManagedJournalStore } {
    let session: InkSession | null = null;
    const store: ManagedJournalStore = new ManagedJournalStore(open, {
      state: (state) => session?.storeStateChanged(state),
      available: (first) => {
        // storeAvailable reports its own failures through fail().
        void session?.storeAvailable(first).then(() => {
          const journal = store.journal;
          if (journal) onJournal?.(journal);
        });
      },
      error: (error) => session?.fail(error),
    });
    session = new InkSession({
      ...options,
      store,
      captured: (id, accepted) => {
        store.noteCaptured(id, accepted);
      },
    });
    session.storeState = store.status;
    return { session, store };
  }

  /** Attaches input; for always-available stores also recovers and renders first. */
  async start(managed?: { start(): void }): Promise<() => void> {
    const detach = this.controller.attach();
    if (managed) managed.start();
    else await this.storeAvailable(true);
    return detach;
  }

  ready(): Promise<void> {
    return this.readyPromise;
  }

  status(): SessionStatus {
    return { ...this.recorder.status(), store: this.storeState };
  }

  /**
   * The store (re)opened. Recovery runs only on the first open and never touches this
   * session's own pending strokes (correction 2d); then queued writes drain.
   */
  async storeAvailable(first: boolean): Promise<void> {
    try {
      if (first) {
        this.recovered = await this.options.store.recover(this.recorder.pendingIds());
        await this.fullRefresh();
        this.readyResolve();
      }
      this.recorder.retry();
    } catch (error) {
      this.fail(error);
    }
  }

  storeStateChanged(state: StoreState): void {
    this.storeState = state;
    this.statusChanged();
  }

  /** Re-reads only the committed stroke (incremental) or everything (`full`, for comparison). */
  refreshStroke(strokeId: string): Promise<void> {
    if (this.refreshMode === "full") return this.fullRefresh();
    this.refreshing = this.refreshing.then(async () => {
      const t0 = performance.now();
      const stroke = await this.options.store.stroke(strokeId);
      if (stroke) this.stored.set(strokeId, stroke);
      const t1 = performance.now();
      this.render(new Set([strokeId]));
      this.timing("incremental", t1 - t0, performance.now() - t1);
    });
    return this.refreshing;
  }

  /** Serialized so an older read can never overwrite a newer view. */
  fullRefresh(): Promise<void> {
    this.refreshing = this.refreshing.then(async () => {
      const t0 = performance.now();
      const all = await this.options.store.strokes();
      this.stored.clear();
      for (const s of all) this.stored.set(s.head.stroke_id, s);
      const t1 = performance.now();
      this.render(null);
      this.timing("full", t1 - t0, performance.now() - t1);
    });
    return this.refreshing;
  }

  hook(): InkPrototypeHook {
    const points = (id: string) => {
      const stroke = this.stored.get(id);
      if (!stroke) throw new Error(`no stroke ${id}`);
      return stroke.points;
    };
    const adapter = this.options.adapter;
    const recovered = () => this.recovered;
    return {
      framework: adapter.name,
      capabilities: this.controller.capabilities,
      get recovered() {
        return recovered();
      },
      ready: () => this.ready(),
      replay: (name, opts) => replayFixture(this.options.surface, fixture(name), opts),
      idle: () => this.recorder.idle().then(() => this.refreshing),
      strokes: () => this.options.store.strokes(),
      chunks: (id) => this.options.store.chunks(id),
      flushes: () => this.recorder.flushes,
      predictedDrawn: () => this.overlay.predictedDrawn,
      errors: () => this.errors,
      recognize: (id) => {
        const score = this.cleanup.recognize(id, points(id)).score;
        this.render(new Set([id]));
        return Promise.resolve(score);
      },
      applyCleanup: (id) => {
        this.cleanup.apply(id, points(id));
        this.render(new Set([id]));
        return Promise.resolve();
      },
      showOriginal: (id) => {
        this.cleanup.showOriginal(id);
        this.render(new Set([id]));
        return Promise.resolve();
      },
      undo: () => {
        const id = this.cleanup.undo();
        this.render(id === null ? null : new Set([id]));
        return Promise.resolve();
      },
      layers: (id) => this.cleanup.of(id),
      renderedPoints: (id) => adapter.renderedPoints(id),
      renderedLayer: (id) => adapter.renderedLayer(id),
      setMode: (mode) => {
        this.controller.mode = mode;
      },
      mode: () => this.controller.mode,
      inking: () => this.controller.inking,
      diagnostics: () => ({ ...this.controller.diagnostics }),
      status: () => this.status(),
      retrySave: () => {
        this.recorder.retry();
      },
      exportUnsaved: () => this.recorder.unsaved(),
      unsavedIds: () => [...this.recorder.pendingIds()],
      refreshTimings: () => this.refreshTimings,
      setRefreshMode: (mode) => {
        this.refreshMode = mode;
      },
    };
  }

  /** Cleanup layers are per stroke; board-level undo (custom board) calls this. */
  render(changed: ReadonlySet<string> | null): void {
    this.options.adapter.render(this.view(changed));
  }

  /** Stored strokes merged with their not-yet-durable points, plus unsaved-only strokes. */
  view(changed: ReadonlySet<string> | null): BoardView {
    const pending = this.recorder.pendingIds();
    const strokes: StoredStroke[] = [];
    for (const [id, s] of this.stored) {
      strokes.push(
        pending.has(id) ? { ...s, points: [...s.points, ...this.recorder.pendingPoints(id)] } : s,
      );
    }
    for (const id of pending) {
      if (this.stored.has(id)) continue;
      const stroke = this.recorder.pendingStroke(id);
      const pts = this.recorder.pendingPoints(id);
      if (!stroke || pts.length === 0) continue;
      strokes.push({
        head: { ...stroke, chunk_count: 0, end_state: "open", pressure_reported: null },
        points: pts,
      });
    }
    return {
      strokes,
      layers: (id) => this.cleanup.of(id),
      unsaved: pending,
      changed: changed === null ? null : new Set([...changed, ...pending]),
    };
  }

  private flushEndRender(): void {
    if (!this.endRender) return;
    this.endRender = false;
    this.overlay.clear();
    this.render(null);
  }

  private statusChanged(): void {
    const status = this.status();
    this.options.onStatus?.(status);
    // Redraw when the unsaved set changes shape, so unsaved ink stays on screen.
    const key = `${status.state}|${String(status.unsavedStrokes)}`;
    if (status.state !== "saving" && key !== this.lastRenderedUnsaved) {
      this.lastRenderedUnsaved = key;
      this.render(null);
    }
  }

  private timing(mode: RefreshMode, read: number, render: number): void {
    this.refreshTimings.push({ mode, strokes: this.stored.size, read_ms: read, render_ms: render });
  }

  fail(error: unknown): void {
    this.errors.push(error instanceof Error ? `${error.name}: ${error.message}` : String(error));
    console.error(error);
  }
}
