import type { ConflictedReceipt, OperationEnvelope, Receipt } from "@cboard/contracts";
import { chunkDigest } from "../digest.js";
import type { StoredChunk, TerminalState } from "../types.js";
import { isBoardBound, type InkJournal } from "./journal.js";
import {
  AdoptionError,
  summarizeLatency,
  type InkServerPort,
  type LatencySummary,
  type OutboxEntry,
  type QuarantineReason,
  type ServerStrokeView,
} from "./types.js";

export type SyncStatus = "synced" | "pending" | "quarantined" | "idle";

export interface SyncOutcome {
  stroke_id: string;
  status: SyncStatus;
  /** True when the caller should try again later (transport failure or contention). */
  retry: boolean;
  detail: string | null;
}

export interface SyncOptions {
  reconcile?: boolean;
}

export interface SyncEngineOptions {
  clock?: () => number;
  /** Bound on reconcile/resend passes for one stroke before it is quarantined as unresolved. */
  maxPasses?: number;
}

type Step = "continue" | "retry" | "quarantined";
type Sent = { kind: "receipt"; receipt: Receipt } | { kind: "transport"; error: string };

const describe = (error: unknown): string =>
  error instanceof Error ? error.message : String(error);

/**
 * Sends the journal to the server and reconciles the two sides. Chunks go in order with their
 * stored envelopes (identical bytes on every retry). Whatever the server says, local original
 * ink is only read, never changed: a stroke that cannot be reconciled is quarantined and
 * exported, not rewritten (INV-2). Network time is measured apart from local persistence.
 */
export class StrokeSyncEngine {
  private readonly clock: () => number;
  private readonly maxPasses: number;
  private readonly networkSamples: number[] = [];
  private chain: Promise<unknown> = Promise.resolve();

  constructor(
    private readonly journal: InkJournal,
    private readonly port: InkServerPort,
    options: SyncEngineOptions = {},
  ) {
    this.clock = options.clock ?? (() => performance.now());
    this.maxPasses = options.maxPasses ?? 8;
  }

  /** Submit-to-receipt time per request, separate from `journal.persistLatency()`. */
  networkLatency(): LatencySummary {
    return summarizeLatency(this.networkSamples);
  }

  /**
   * Syncs every active stroke with unacknowledged work. Safe to call repeatedly. Pass
   * `reconcile` on start-up or reconnect to compare each stroke with the server first, which
   * is what finds server-ahead chunks and acknowledgments lost before a restart.
   */
  async syncAll(options: SyncOptions = {}): Promise<SyncOutcome[]> {
    const out: SyncOutcome[] = [];
    for (const rec of await this.journal.syncRecords()) {
      if (rec.status === "active") out.push(await this.syncStroke(rec.stroke_id, options));
    }
    return out;
  }

  /** One stroke at a time: calls are queued so a stroke never has two requests in flight. */
  syncStroke(strokeId: string, options: SyncOptions = {}): Promise<SyncOutcome> {
    const run = this.chain.then(() => this.sync(strokeId, options.reconcile === true));
    this.chain = run.catch(() => undefined);
    return run;
  }

  private async sync(strokeId: string, reconcileFirst: boolean): Promise<SyncOutcome> {
    let lastCause = "";
    if (reconcileFirst && (await this.journal.syncRecord(strokeId))?.status === "active") {
      const step = await this.reconcile(strokeId, "reconcile on start");
      if (step === "retry") return this.outcome(strokeId, "pending", true, "server unreachable");
      if (step === "quarantined") {
        const rec = await this.journal.syncRecord(strokeId);
        return this.outcome(strokeId, "quarantined", false, rec?.quarantine?.detail ?? null);
      }
    }
    // A pass that re-derives a Board-bound envelope is progress, not a stall: it resets the budget,
    // so a long queued stroke is not quarantined as "unresolved" for being long.
    let stalled = 0;
    while (stalled < this.maxPasses) {
      stalled++;
      const rec = await this.journal.syncRecord(strokeId);
      if (!rec) return this.outcome(strokeId, "idle", false, null);
      if (rec.status === "quarantined") {
        return this.outcome(strokeId, "quarantined", false, rec.quarantine?.detail ?? null);
      }
      const sent = await this.sendPending(strokeId);
      if (sent.step === "retry") return this.outcome(strokeId, "pending", true, sent.detail);
      if (sent.step === "quarantined")
        return this.outcome(strokeId, "quarantined", false, sent.detail);
      if (sent.step === "continue") {
        lastCause = sent.detail;
        if (sent.progress) stalled = 0;
        continue;
      }
      const sealed = await this.sendSeal(strokeId);
      if (sealed.step === "retry") return this.outcome(strokeId, "pending", true, sealed.detail);
      if (sealed.step === "quarantined") {
        return this.outcome(strokeId, "quarantined", false, sealed.detail);
      }
      if (sealed.done) return this.outcome(strokeId, "synced", false, null);
      lastCause = sealed.detail;
    }
    await this.quarantine(
      strokeId,
      "unresolved",
      `no progress after ${String(this.maxPasses)} passes: ${lastCause}`,
      null,
    );
    return this.outcome(strokeId, "quarantined", false, lastCause);
  }

  /** Sends unacknowledged chunks in order. "continue" means state changed: loop again. */
  private async sendPending(
    strokeId: string,
  ): Promise<{ step: Step | "done"; detail: string; progress?: true }> {
    for (const entry of await this.journal.pendingOutbox(strokeId)) {
      if (entry.envelope_json === null) {
        return { step: "continue", detail: `chunk ${String(entry.index)} has no envelope` };
      }
      const sent = await this.send(entry.envelope_json);
      if (sent.kind === "transport") return { step: "retry", detail: sent.error };
      if (sent.receipt.outcome === "ACCEPTED") {
        await this.journal.confirmThrough(strokeId, entry.index + 1);
        continue;
      }
      const cause = receiptCause(sent.receipt);
      const step = await this.reconcile(strokeId, cause);
      if (step !== "continue") return { step, detail: cause };
      const recovery = await this.reissueIfBoardStale(entry, sent.receipt);
      if (recovery === "reissued") {
        return {
          step: "continue",
          detail: "re-derived without the stale Board precondition",
          progress: true,
        };
      }
      if (recovery === "retry") return { step: "retry", detail: "server unreachable" };
      // Any other stale answer is a precondition the server's current state no longer meets, not
      // proof of divergence: reconcile found the chunks consistent, so keep the entry as it is
      // and report it pending instead of burning passes into a quarantine.
      if (isStale(sent.receipt) && (await this.stillPending(entry))) {
        return { step: "retry", detail: `${cause}: awaiting reconciliation` };
      }
      return { step: "continue", detail: cause };
    }
    return { step: "done", detail: "" };
  }

  /**
   * A stored envelope that still carries a Board precondition can come back terminally
   * CONFLICTED because only the Board moved. That is not ink divergence and never quarantines.
   * Re-derivation under a new key is allowed only when ALL hold: the receipt names the Board
   * (and not the Stroke) as the stale target; reconcile has already matched our chunks to the
   * server's; and a fresh read shows the server does not hold this chunk (so the earlier
   * attempt did not apply). The original envelope and its recorded receipt stay as they are;
   * the journal swaps in the replacement with a compare-and-set, so concurrent passes cannot
   * stack duplicates.
   */
  private async reissueIfBoardStale(
    entry: OutboxEntry,
    receipt: Receipt,
  ): Promise<"reissued" | "retry" | "none"> {
    if (!isStale(receipt) || !isBoardBound(entry.envelope_json)) return "none";
    const sent = JSON.parse(entry.envelope_json ?? "null") as OperationEnvelope;
    const stroke = sent.targets.find((t) => t.kind === "Stroke");
    const board = sent.targets.find((t) => t.kind === "Board");
    const now = (kind: string) => receipt.current_revisions.find((c) => c.kind === kind);
    if (!stroke || !board || now("Stroke")?.revision !== stroke.expected_revision) return "none";
    if (now("Board") === undefined || now("Board")?.revision === board.expected_revision) {
      return "none";
    }
    let view: ServerStrokeView | null;
    try {
      view = await this.port.stroke(entry.stroke_id);
    } catch {
      return "retry";
    }
    const serverChunks = view === null ? 0 : view.chunks.length;
    if (serverChunks !== entry.index || (view !== null && view.end_state !== "open")) {
      return "none";
    }
    const expected = { idempotency_key: entry.idempotency_key, generation: entry.generation ?? 0 };
    if (await this.journal.reissueBoardBoundAppend(entry.stroke_id, entry.index, expected)) {
      return "reissued";
    }
    // Lost the race: another pass already replaced it. That is progress, not a failure.
    const current = (await this.journal.outbox(entry.stroke_id)).find(
      (e) => e.index === entry.index,
    );
    return current?.state === "pending" && (current.generation ?? 0) > expected.generation
      ? "reissued"
      : "none";
  }

  private async stillPending(entry: OutboxEntry): Promise<boolean> {
    return (await this.journal.pendingOutbox(entry.stroke_id)).some(
      (e) => e.index === entry.index && e.idempotency_key === entry.idempotency_key,
    );
  }

  /** Builds (if needed) and sends the SealStroke for a durable seal intent. */
  private async sendSeal(
    strokeId: string,
  ): Promise<{ step: Step | "done"; done: boolean; detail: string }> {
    const intent = await this.journal.sealRecord(strokeId);
    if (!intent || intent.state === "confirmed") return { step: "done", done: true, detail: "" };
    let seal = intent;
    if (seal.envelope_json === null) {
      let view: ServerStrokeView | null;
      try {
        view = await this.port.stroke(strokeId);
      } catch (error) {
        return { step: "retry", done: false, detail: describe(error) };
      }
      if (!view || view.end_state !== "open" || view.chunks.length !== seal.expected_chunk_count) {
        const step = await this.reconcile(strokeId, "seal precondition differs from the server");
        return {
          step: step === "continue" ? "continue" : step,
          done: false,
          detail: "reconciled before seal",
        };
      }
      if (view.chunks[seal.expected_chunk_count - 1]?.digest !== seal.last_chunk_digest) {
        await this.quarantine(
          strokeId,
          "digest_diverged",
          "last chunk digest differs from the server",
          view,
        );
        return { step: "quarantined", done: false, detail: "digest_diverged" };
      }
      seal = await this.journal.buildSeal(strokeId, view.revision);
    }
    const envelope = seal.envelope_json;
    if (envelope === null) throw new Error("seal envelope missing after build");
    const sent = await this.send(envelope);
    if (sent.kind === "transport") return { step: "retry", done: false, detail: sent.error };
    const receipt = sent.receipt;
    if (receipt.outcome === "ACCEPTED") {
      await this.journal.confirmSeal(strokeId);
      return { step: "done", done: true, detail: "" };
    }
    if (receipt.outcome === "CONFLICTED" && receipt.reason_code === "STALE_PRECONDITION") {
      await this.journal.discardSealEnvelope(strokeId);
      return { step: "continue", done: false, detail: "stale seal revision" };
    }
    if (receipt.outcome === "REJECTED" && receipt.reason_code === "STROKE_DIGEST_MISMATCH") {
      await this.quarantine(
        strokeId,
        "digest_diverged",
        receipt.explanation,
        await this.safeView(strokeId),
      );
      return { step: "quarantined", done: false, detail: "digest_diverged" };
    }
    const cause = receiptCause(receipt);
    if (receipt.outcome === "REJECTED" && receipt.reason_code === "STROKE_SEALED") {
      const step = await this.reconcile(strokeId, cause);
      return { step: step === "continue" ? "continue" : step, done: false, detail: cause };
    }
    await this.quarantine(strokeId, "rejected", cause, await this.safeView(strokeId));
    return { step: "quarantined", done: false, detail: cause };
  }

  /**
   * Compares local chunks with the server's and settles the difference: acknowledges what the
   * server already holds (lost ack), adopts verified server-ahead chunks atomically, and
   * quarantines anything that cannot be reconciled without touching original ink.
   */
  private async reconcile(strokeId: string, cause: string): Promise<Step> {
    let view: ServerStrokeView | null;
    try {
      view = await this.port.stroke(strokeId);
    } catch {
      return "retry";
    }
    const rec = await this.journal.syncRecord(strokeId);
    const local = await this.journal.stroke(strokeId);
    const chunks = await this.journal.chunks(strokeId);
    if (!rec || !local) return "retry";
    if (!view) {
      if (rec.confirmed_chunks > 0) {
        await this.quarantine(
          strokeId,
          "server_behind_confirmed",
          "server has no stroke that it acknowledged",
          null,
        );
        return "quarantined";
      }
      return "continue";
    }
    if (
      view.pointer_type !== local.head.pointer_type ||
      view.coordinate_space !== local.head.coordinate_space ||
      view.board_id !== rec.board_id
    ) {
      await this.quarantine(
        strokeId,
        "metadata_diverged",
        "stroke metadata differs from the server",
        view,
      );
      return "quarantined";
    }
    const common = Math.min(chunks.length, view.chunks.length);
    for (let i = 0; i < common; i++) {
      const mine = chunks[i];
      const theirs = view.chunks[i];
      if (mine?.id !== theirs?.id || mine?.digest !== theirs?.digest) {
        await this.quarantine(
          strokeId,
          "chunk_diverged",
          `chunk ${String(i)} differs from the server`,
          view,
        );
        return "quarantined";
      }
    }
    if (view.chunks.length < rec.confirmed_chunks) {
      await this.quarantine(
        strokeId,
        "server_behind_confirmed",
        "server holds fewer chunks than it acknowledged",
        view,
      );
      return "quarantined";
    }
    // Lost ack: the server already holds this prefix, so it is acknowledged, not resent.
    if (common > rec.confirmed_chunks) await this.journal.confirmThrough(strokeId, common);

    if (view.chunks.length > chunks.length)
      return this.adoptAhead(strokeId, local.head.end_state, view, chunks.length);

    if (view.end_state !== "open") return this.settleTerminal(strokeId, view, chunks.length, cause);
    return "continue";
  }

  private async adoptAhead(
    strokeId: string,
    localEnd: string,
    view: ServerStrokeView,
    from: number,
  ): Promise<Step> {
    if (localEnd !== "open") {
      await this.quarantine(
        strokeId,
        "server_ahead_unadoptable",
        `local stroke is sealed with ${String(from)} chunks; server has ${String(view.chunks.length)}`,
        view,
      );
      return "quarantined";
    }
    let fetched;
    try {
      fetched = await this.port.chunks(strokeId, from, view.chunks.length);
    } catch {
      return "retry";
    }
    const verified: StoredChunk[] = [];
    const bad = await this.verify(strokeId, fetched, view, from, verified);
    if (bad !== null) {
      await this.quarantine(strokeId, "server_ahead_unverified", bad, view);
      return "quarantined";
    }
    const terminal: TerminalState | null = view.end_state === "open" ? null : view.end_state;
    try {
      await this.journal.adopt(strokeId, verified, terminal);
    } catch (error) {
      if (!(error instanceof AdoptionError)) throw error;
      await this.quarantine(strokeId, "server_ahead_unverified", error.message, view);
      return "quarantined";
    }
    return "continue";
  }

  /** Every chunk must match the server's listing and its own points, in sequence, or none is adopted. */
  private async verify(
    strokeId: string,
    fetched: readonly {
      id: string;
      index: number;
      digest: string;
      points: StoredChunk["points"];
    }[],
    view: ServerStrokeView,
    from: number,
    out: StoredChunk[],
  ): Promise<string | null> {
    const expected = view.chunks.length - from;
    if (fetched.length !== expected) {
      return `expected ${String(expected)} chunks, received ${String(fetched.length)}`;
    }
    for (let i = 0; i < fetched.length; i++) {
      const c = fetched[i];
      const listed = view.chunks[from + i];
      if (!c || !listed) return `missing chunk ${String(from + i)}`;
      if (c.index !== from + i) return `chunk index ${String(c.index)} out of sequence`;
      if (c.id !== listed.id || c.digest !== listed.digest) {
        return `chunk ${String(c.index)} differs from the server listing`;
      }
      if (c.points.length === 0) return `chunk ${String(c.index)} has no points`;
      if ((await chunkDigest(c.points)) !== c.digest) {
        return `chunk ${String(c.index)} points do not match its digest`;
      }
      out.push({
        stroke_id: strokeId,
        index: c.index,
        id: c.id,
        points: c.points,
        digest: c.digest,
      });
    }
    return null;
  }

  /** Server sealed the stroke: confirm an identical seal, or record a conflicting terminal state. */
  private async settleTerminal(
    strokeId: string,
    view: ServerStrokeView,
    localChunks: number,
    cause: string,
  ): Promise<Step> {
    const seal = await this.journal.sealRecord(strokeId);
    if (view.chunks.length < localChunks) {
      await this.quarantine(
        strokeId,
        "server_sealed_early",
        `server sealed ${view.end_state} at ${String(view.chunks.length)} chunks; local has ${String(localChunks)} (${cause})`,
        view,
      );
      return "quarantined";
    }
    if (seal) {
      if (seal.end_state === view.end_state && seal.expected_chunk_count === view.chunks.length) {
        await this.journal.confirmSeal(strokeId);
        return "continue";
      }
      await this.quarantine(
        strokeId,
        "terminal_conflict",
        `local sealed ${seal.end_state}, server sealed ${view.end_state}`,
        view,
      );
      return "quarantined";
    }
    if (view.end_state === "open") return "continue";
    // Local stroke still open and equal to the server's sealed one: seal locally to match.
    await this.journal.adopt(strokeId, [], view.end_state);
    return "continue";
  }

  private async safeView(strokeId: string): Promise<ServerStrokeView | null> {
    try {
      return await this.port.stroke(strokeId);
    } catch {
      return null;
    }
  }

  private async quarantine(
    strokeId: string,
    reason: QuarantineReason,
    detail: string,
    view: ServerStrokeView | null,
  ): Promise<void> {
    await this.journal.quarantine(strokeId, {
      reason,
      detail,
      at: this.clock(),
      server:
        view === null
          ? null
          : { revision: view.revision, end_state: view.end_state, chunk_count: view.chunks.length },
    });
  }

  private async send(body: string): Promise<Sent> {
    const started = this.clock();
    try {
      const receipt = await this.port.submit(body);
      this.networkSamples.push(this.clock() - started);
      return { kind: "receipt", receipt };
    } catch (error) {
      return { kind: "transport", error: describe(error) };
    }
  }

  private outcome(
    strokeId: string,
    status: SyncStatus,
    retry: boolean,
    detail: string | null,
  ): SyncOutcome {
    return { stroke_id: strokeId, status, retry, detail };
  }
}

function isStale(receipt: Receipt): receipt is ConflictedReceipt {
  return receipt.outcome === "CONFLICTED" && receipt.reason_code === "STALE_PRECONDITION";
}

function receiptCause(receipt: Receipt): string {
  if (receipt.outcome === "ACCEPTED") return "accepted";
  return `${receipt.outcome} ${receipt.reason_code}`;
}
