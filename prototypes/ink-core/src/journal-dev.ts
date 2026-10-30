import type { OperationEnvelope, Uuid } from "@cboard/contracts";
import {
  FaultyBackend,
  HttpInkPort,
  IdbBackend,
  InkJournal,
  StrokeSyncEngine,
  chunkDigest,
  type EnvelopeBuilder,
  type OutboxEntry,
  type SealRecord,
  type StoredStroke,
  type SyncOutcome,
  type SyncRecord,
} from "@cboard/ink";

/**
 * Dev-only wiring that lets browser tests exercise the durable ink journal and its sync against
 * a real API (`?journal=1`). Identity comes from `window.__inkJournalConfig`, which a test sets
 * before the page loads. Production builds never read it: callers pass `import.meta.env.DEV`.
 */
export interface JournalDevConfig {
  /** IndexedDB database holding the journal. */
  dbName: string;
  /** API origin and path prefix, without a trailing slash. */
  baseUrl: string;
  workspaceId: string;
  boardId: string;
  /** The signed-in human; envelopes are cut for this actor. */
  principalId: string;
  csrf: { header: string; token: string };
  /**
   * Cuts envelopes the way a pre-change client did, with a Board precondition at this
   * revision, so a test can queue legacy envelopes in a real browser.
   */
  legacyBoardRevision?: number;
}

/** What `window.__inkSync` exposes: the open journal's durable state and a sync trigger. */
export interface InkSyncHook {
  ready(): Promise<void>;
  syncAll(reconcile: boolean): Promise<SyncOutcome[]>;
  snapshot(): Promise<{
    strokes: StoredStroke[];
    outbox: OutboxEntry[];
    seals: SealRecord[];
    sync: SyncRecord[];
  }>;
}

/** What `window.__inkLab` exposes: the journal classes, for raw crash tests in a real browser. */
export interface InkLab {
  IdbBackend: typeof IdbBackend;
  FaultyBackend: typeof FaultyBackend;
  InkJournal: typeof InkJournal;
  chunkDigest: typeof chunkDigest;
  builder(config: JournalDevConfig): EnvelopeBuilder;
}

declare global {
  interface Window {
    __inkJournalConfig?: JournalDevConfig;
    __inkSync?: InkSyncHook;
    __inkLab?: InkLab;
  }
}

export function journalDevConfig(dev: boolean, search = location.search): JournalDevConfig | null {
  if (!dev || !new URLSearchParams(search).has("journal")) return null;
  return window.__inkJournalConfig ?? null;
}

function envelopeBuilder(config: JournalDevConfig): EnvelopeBuilder {
  return {
    build(draft): OperationEnvelope {
      return {
        operation_id: draft.operation_id,
        workspace_id: config.workspaceId as Uuid,
        name: draft.name,
        actor: {
          kind: "human",
          id: config.principalId as Uuid,
          job_id: null,
        },
        on_behalf_of: config.principalId as Uuid,
        authz_context: { action: "apply", policy_ref: null, approval_id: null, grant_ref: null },
        targets:
          config.legacyBoardRevision === undefined
            ? draft.targets
            : [
                ...draft.targets,
                {
                  kind: "Board",
                  id: config.boardId as Uuid,
                  expected_revision: config.legacyBoardRevision,
                },
              ],
        causation: { job_id: null, operation_id: null },
        idempotency_key: draft.idempotency_key,
        lease: null,
        payload: draft.payload,
      };
    },
  };
}

/** Installs `window.__inkLab` and returns the pieces `InkSession.withJournal` needs. */
export function journalDevWiring(config: JournalDevConfig): {
  open: () => Promise<InkJournal>;
  onJournal: (journal: InkJournal) => void;
} {
  window.__inkLab = {
    IdbBackend,
    FaultyBackend,
    InkJournal,
    chunkDigest,
    builder: envelopeBuilder,
  };
  let opened: () => void = () => undefined;
  const ready = new Promise<void>((resolve) => {
    opened = resolve;
  });
  return {
    open: async () =>
      new InkJournal(await IdbBackend.open(config.dbName), {
        scope: { boardId: config.boardId, frameId: null },
        builder: envelopeBuilder(config),
      }),
    onJournal: (journal) => {
      const engine = new StrokeSyncEngine(
        journal,
        new HttpInkPort({
          baseUrl: config.baseUrl,
          workspaceId: config.workspaceId,
          csrf: config.csrf,
        }),
      );
      window.__inkSync = {
        ready: () => ready,
        syncAll: (reconcile) => engine.syncAll({ reconcile }),
        snapshot: async () => {
          const strokes = await journal.strokes();
          const sync = await journal.syncRecords();
          const outbox = (
            await Promise.all(strokes.map((s) => journal.outbox(s.head.stroke_id)))
          ).flat();
          const seals: SealRecord[] = [];
          for (const s of strokes) {
            const seal = await journal.sealRecord(s.head.stroke_id);
            if (seal) seals.push(seal);
          }
          return { strokes, outbox, seals, sync };
        },
      };
      opened();
    },
  };
}
