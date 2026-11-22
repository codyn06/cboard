import type { OperationEnvelope, Uuid } from "@cboard/contracts";
import {
  HttpInkPort,
  IdbBackend,
  InkJournal,
  InputController,
  ManagedJournalStore,
  StrokeRecorder,
  StrokeSyncEngine,
  type CaptureSink,
  type EnvelopeBuilder,
  type InkPoint,
  type SaveStatus,
  type StoreState,
  type SyncOutcome,
} from "@cboard/ink";

/**
 * Board ink capture wired to durable storage and the API: pointer input -> StrokeRecorder ->
 * ManagedJournalStore (IndexedDB, each chunk stored with its immutable retry envelope) ->
 * StrokeSyncEngine -> HttpInkPort. Capture never waits on the network or on IndexedDB opening,
 * and original points are never rewritten (INV-2); a reload recovers from the journal and the
 * engine reconciles with the server.
 */
export interface BoardInkConfig {
  /** IndexedDB database for this principal, workspace and board. */
  dbName: string;
  /** API origin and path prefix without a trailing slash (empty for same-origin). */
  baseUrl: string;
  workspaceId: string;
  boardId: string;
  principalId: string;
  csrf: { header: string; token: string };
}

export interface BoardInkStatus {
  store: StoreState;
  save: SaveStatus | null;
  /** Strokes in the local journal. */
  local: number;
  /** Strokes whose chunks and seal the server acknowledged. */
  synced: number;
  /** Strokes with work not yet acknowledged (offline, retrying, or still being drawn). */
  pending: number;
  quarantined: number;
  lastError: string | null;
}

const RETRY_MS = 1500;
const SYNC_DEBOUNCE_MS = 150;

function builderFor(config: BoardInkConfig): EnvelopeBuilder {
  return {
    build(draft): OperationEnvelope {
      return {
        operation_id: draft.operation_id,
        workspace_id: config.workspaceId as Uuid,
        name: draft.name,
        actor: { kind: "human", id: config.principalId as Uuid, job_id: null },
        on_behalf_of: config.principalId as Uuid,
        authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
        targets: draft.targets,
        causation: { job_id: null, operation_id: null },
        idempotency_key: draft.idempotency_key,
        lease: null,
        payload: draft.payload,
      };
    },
  };
}

export class BoardInk {
  private readonly strokes = new Map<string, readonly InkPoint[]>();
  private live: readonly InkPoint[] = [];
  private engine: StrokeSyncEngine | null = null;
  private storeState: StoreState = "opening";
  private lastError: string | null = null;
  private counts = { local: 0, synced: 0, pending: 0, quarantined: 0 };
  private syncTimer: ReturnType<typeof setTimeout> | null = null;
  private syncing = false;
  private syncAgain: { reconcile: boolean } | null = null;
  private disposed = false;
  private readonly recorder: StrokeRecorder;
  private readonly store: ManagedJournalStore;
  private readonly controller: InputController;

  constructor(
    private readonly surface: HTMLElement,
    private readonly canvas: HTMLCanvasElement,
    private readonly config: BoardInkConfig,
    private readonly onStatus: (status: BoardInkStatus) => void,
  ) {
    this.store = new ManagedJournalStore(
      async () =>
        new InkJournal(await IdbBackend.open(config.dbName), {
          scope: { boardId: config.boardId, frameId: null },
          builder: builderFor(config),
        }),
      {
        state: (state) => {
          this.storeState = state;
          this.publish();
        },
        available: () => {
          void this.onAvailable();
        },
        error: (error) => {
          this.fail(error);
        },
      },
    );
    this.recorder = new StrokeRecorder(
      this.store,
      {
        live: (_id, points) => {
          this.live = points;
          this.draw();
        },
        captured: (id, accepted) => {
          this.store.noteCaptured(id, accepted);
        },
        committed: (id) => {
          void this.refresh(id).then(() => {
            this.scheduleSync(false);
          });
        },
        status: () => {
          this.publish();
        },
        error: (error) => {
          this.fail(error);
        },
      },
      "board",
    );
    const recorder = this.recorder;
    const sink: CaptureSink = {
      begin: (pointer) => recorder.begin(pointer),
      points: (points) => recorder.points(points),
      predicted: () => undefined,
      end: (state) => {
        recorder.end(state);
        this.live = [];
      },
    };
    this.controller = new InputController({
      surface,
      toCanvas: (clientX, clientY) => {
        const rect = canvas.getBoundingClientRect();
        return { x: clientX - rect.left, y: clientY - rect.top };
      },
      sink,
      mode: "draw",
    });
  }

  /** Attaches input and opens the journal. Returns the disposer. */
  start(): () => void {
    const detach = this.controller.attach();
    this.store.start();
    this.draw();
    // The stroke colour is the --ink token, so a theme change needs a redraw.
    const themeWatch = new MutationObserver(() => {
      this.draw();
    });
    themeWatch.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    return () => {
      this.disposed = true;
      themeWatch.disconnect();
      detach();
      this.store.close();
      if (this.syncTimer !== null) clearTimeout(this.syncTimer);
    };
  }

  /** Syncs now (for a test or a manual retry); resolves when the pass finishes. */
  syncNow(): Promise<void> {
    return this.runSync(true);
  }

  private fail(error: unknown): void {
    this.lastError = error instanceof Error ? error.message : String(error);
    this.publish();
  }

  /** First open: recover interrupted strokes, redraw from the journal, then reconcile to server. */
  private async onAvailable(): Promise<void> {
    const journal = this.store.journal;
    if (!journal || this.disposed) return;
    try {
      await this.store.recover(this.recorder.pendingIds());
      for (const stroke of await this.store.strokes())
        this.strokes.set(stroke.head.stroke_id, stroke.points);
      this.draw();
      this.engine = new StrokeSyncEngine(
        journal,
        new HttpInkPort({
          baseUrl: this.config.baseUrl,
          workspaceId: this.config.workspaceId,
          csrf: this.config.csrf,
        }),
      );
      this.recorder.retry();
      await this.runSync(true);
    } catch (error) {
      this.fail(error);
    }
  }

  private async refresh(strokeId: string): Promise<void> {
    try {
      const stroke = await this.store.stroke(strokeId);
      if (stroke) this.strokes.set(strokeId, stroke.points);
      this.draw();
      await this.recount();
    } catch (error) {
      this.fail(error);
    }
  }

  private scheduleSync(reconcile: boolean): void {
    if (this.disposed) return;
    if (this.syncTimer !== null) clearTimeout(this.syncTimer);
    this.syncTimer = setTimeout(() => {
      this.syncTimer = null;
      void this.runSync(reconcile);
    }, SYNC_DEBOUNCE_MS);
  }

  private async runSync(reconcile: boolean): Promise<void> {
    const engine = this.engine;
    if (!engine || this.disposed) return;
    if (this.syncing) {
      this.syncAgain = { reconcile: reconcile || (this.syncAgain?.reconcile ?? false) };
      return;
    }
    this.syncing = true;
    let outcomes: SyncOutcome[] = [];
    try {
      outcomes = await engine.syncAll({ reconcile });
    } catch (error) {
      this.fail(error);
    } finally {
      this.syncing = false;
    }
    await this.recount();
    // Transport failures keep their journal entries; try the same bytes again later.
    if (outcomes.some((o) => o.retry) || this.counts.pending > 0) this.scheduleRetry();
    const again = this.syncAgain;
    this.syncAgain = null;
    if (again) await this.runSync(again.reconcile);
  }

  private scheduleRetry(): void {
    if (this.disposed || this.syncTimer !== null) return;
    this.syncTimer = setTimeout(() => {
      this.syncTimer = null;
      void this.runSync(true);
    }, RETRY_MS);
  }

  private async recount(): Promise<void> {
    const journal = this.store.journal;
    if (!journal) return;
    const strokes = await journal.strokes();
    let synced = 0;
    let pending = 0;
    let quarantined = 0;
    for (const stroke of strokes) {
      const id = stroke.head.stroke_id;
      const record = await journal.syncRecord(id);
      if (record?.status === "quarantined") {
        quarantined++;
        continue;
      }
      const outbox = await journal.pendingOutbox(id);
      const seal = await journal.sealRecord(id);
      if (outbox.length === 0 && seal?.state === "confirmed") synced++;
      else pending++;
    }
    this.counts = { local: strokes.length, synced, pending, quarantined };
    this.publish();
  }

  private publish(): void {
    if (this.disposed) return;
    this.onStatus({
      store: this.storeState,
      save: this.recorder.status(),
      ...this.counts,
      lastError: this.lastError,
    });
  }

  private draw(): void {
    const ctx = this.canvas.getContext("2d");
    if (!ctx) return;
    ctx.clearRect(0, 0, this.canvas.width, this.canvas.height);
    ctx.lineWidth = 2;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.strokeStyle =
      getComputedStyle(this.canvas).getPropertyValue("--ink").trim() || "CanvasText";
    const trace = (points: readonly InkPoint[]) => {
      const first = points[0];
      if (!first) return;
      ctx.beginPath();
      ctx.moveTo(first.x, first.y);
      for (const p of points.slice(1)) ctx.lineTo(p.x, p.y);
      if (points.length === 1) ctx.lineTo(first.x + 0.01, first.y);
      ctx.stroke();
    };
    for (const points of this.strokes.values()) trace(points);
    trace(this.live);
  }
}
